//! Compaction driven by a model's context budget instead of a character count.

use rusty_runtime::locks::MutexExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use rusty_protocol::backend::ExecutionRequest;
use rusty_protocol::ids::MessageId;

use rusty_runtime::traits::Workspace;

use crate::compaction::{
    chars_of, clip_longest, drop_prefix, elide_tool_results, newest_that_fit, truncation_note,
    Retention,
};
use crate::observability::{
    CompactionMode, CompactionPhase, CompactionTelemetry, ContextObserver, MeasurementStage,
};
use crate::policy::{ContextBudget, ContextDecision, ContextPolicy, TokenEstimate};
use crate::provider::{ContextObservation, ContextProvider};
use crate::visibility::outcome_of;
use crate::visibility::CompactionOperation;
use crate::windows::ModelWindows;
use rusty_protocol::events::CompactionType;

/// A record of one compaction decision, kept for observability.
///
/// This is provider-instance-scoped bookkeeping (in-memory, not yet part of
/// the durable per-agent snapshot) — see
/// [`PolicyDrivenCompactionProvider::last_compaction`] for the caveat on
/// what "durable lineage" means today versus the fuller cross-crate wiring
/// (updating `rusty_agent_core::context_state::AgentContextState` via a real
/// command round-trip) that would be needed to make this survive a restart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompactionRecord {
    /// Estimated input tokens *before* compaction.
    pub projected_input_tokens: u64,
    /// Whether the estimate came from a real tokenizer (always `false`
    /// today — see the char/4 approximation note on
    /// [`PolicyDrivenCompactionProvider`]).
    pub exact: bool,
    /// Pressure percentage that triggered this decision (100 = exactly at
    /// the safe input budget).
    pub pressure_percent: u16,
    /// How many trailing messages were kept after compaction.
    pub kept_messages: usize,
}

/// Token-budget-aware compaction, driven by [`ContextPolicy`] rather than a
/// fixed byte count.
///
/// Estimates the projected input size with a conservative
/// characters-divided-by-4 heuristic (`TokenEstimate::approximate` — real
/// per-provider tokenization is out of scope here, matching this crate's
/// existing stance that exact token counting is provider-specific), asks
/// `ContextPolicy::evaluate` whether that's proceed / schedule-background /
/// compact-now pressure against the model's real context window, and only
/// then drops trailing messages down to the policy's `target_tokens` — as
/// opposed to [`TruncatingCompactionProvider`](crate::providers::TruncatingCompactionProvider)'s fixed `max_chars` cutoff,
/// which has no notion of *which* model it's assembling for.
///
/// The window is the one of the request's own model
/// ([`with_model_windows`](Self::with_model_windows)), so a session that
/// changes model mid-flight (`ConfigureExecution`) compacts for the new one.
/// When it is unknown (the model's catalog entry doesn't report one), this
/// falls back to `TruncatingCompactionProvider`'s behavior rather than
/// silently skipping compaction — a known model gets policy-aware sizing, an
/// unknown one still gets a safety-net cap. So does a window too small for
/// the policy's output reserve, with a cap of half the window.
pub struct PolicyDrivenCompactionProvider {
    inner: Arc<dyn ContextProvider>,
    policy: ContextPolicy,
    windows: Arc<ModelWindows>,
    keep_recent: usize,
    /// Fallback raw character cap used only when the model's window is unknown.
    fallback_max_chars: usize,
    retention: Retention,
    last_compaction: Mutex<Option<CompactionRecord>>,
    observer: Option<ContextObserver>,
    compaction_count: AtomicU64,
}

/// Chars-per-token approximation used when no real tokenizer is available.
/// Deliberately conservative (undercounts tokens... no — overcounts input
/// size relative to typical English text, which averages ~4 chars/token) so
/// this errs toward compacting a little early rather than a little late.
pub const APPROX_CHARS_PER_TOKEN: usize = 4;

/// However large the instructions and tools are, the history keeps this much.
const MIN_MESSAGE_CHARS: usize = 4_000;

pub(crate) fn estimate_tokens(request: &ExecutionRequest) -> TokenEstimate {
    let total_chars = fixed_chars(request).saturating_add(chars_of(&request.messages));
    TokenEstimate::approximate((total_chars / APPROX_CHARS_PER_TOKEN) as u64)
}

/// The part of a request no compaction can shorten: its instructions and its tool definitions.
pub(crate) fn fixed_chars(request: &ExecutionRequest) -> usize {
    let tools: usize = request
        .tools
        .iter()
        .map(|tool| tool.name.len() + tool.description.len() + tool.input_schema.to_string().len())
        .sum();
    request.system_prompt.len().saturating_add(tools)
}

impl PolicyDrivenCompactionProvider {
    pub fn new(
        inner: Arc<dyn ContextProvider>,
        policy: ContextPolicy,
        context_window: Option<u64>,
        keep_recent: usize,
        fallback_max_chars: usize,
    ) -> Self {
        Self {
            inner,
            policy,
            windows: Arc::new(ModelWindows::new(context_window)),
            keep_recent,
            fallback_max_chars,
            retention: Retention::default(),
            last_compaction: Mutex::new(None),
            observer: None,
            compaction_count: AtomicU64::new(0),
        }
    }

    /// Sizes each request by its own model's window, instead of one window for all of them.
    pub fn with_model_windows(mut self, windows: Arc<ModelWindows>) -> Self {
        self.windows = windows;
        self
    }

    /// Attach bounded, non-blocking context telemetry.
    pub fn with_observer(mut self, observer: ContextObserver) -> Self {
        self.observer = Some(observer);
        self
    }

    /// The most recent compaction decision this provider instance made, if
    /// any. See the struct doc comment for what "durable" does and doesn't
    /// mean here today.
    pub fn last_compaction(&self) -> Option<CompactionRecord> {
        *self.last_compaction.lock_or_recover()
    }

    /// Total number of times this provider instance has actually compacted
    /// (not counted: `Proceed`/`ScheduleBackgroundCompaction` decisions that
    /// didn't truncate anything).
    pub fn compaction_count(&self) -> u64 {
        self.compaction_count.load(Ordering::Relaxed)
    }

    /// Messages that must survive compaction regardless of age.
    pub fn with_pinned_messages(mut self, ids: impl IntoIterator<Item = MessageId>) -> Self {
        self.retention.pinned.extend(ids);
        self
    }

    /// Also keep the first user message (the original task) verbatim.
    pub fn with_anchor_first_user_message(mut self, anchor: bool) -> Self {
        self.retention.anchor_first_user = anchor;
        self
    }

    fn record(&self, tokens: usize, exact: bool, pressure_percent: u16, kept_messages: usize) {
        *self.last_compaction.lock_or_recover() = Some(CompactionRecord {
            projected_input_tokens: tokens as u64,
            exact,
            pressure_percent,
            kept_messages,
        });
        self.compaction_count.fetch_add(1, Ordering::Relaxed);
    }

    fn compact_to(&self, mut request: ExecutionRequest, keep: usize) -> ExecutionRequest {
        drop_prefix(
            &mut request.messages,
            keep,
            &self.retention,
            truncation_note,
        );
        request
    }
}

#[async_trait]
impl ContextProvider for PolicyDrivenCompactionProvider {
    async fn assemble(
        &self,
        request: ExecutionRequest,
        workspace: &dyn Workspace,
    ) -> ExecutionRequest {
        let request = self.inner.assemble(request, workspace).await;
        self.compact_observed(request, None).await
    }

    /// As `assemble`, reporting the compaction as one standard operation when it has work to do,
    /// including the unknown-window fallback.
    async fn assemble_with_observation(
        &self,
        request: ExecutionRequest,
        workspace: &dyn Workspace,
        observation: &ContextObservation,
    ) -> ExecutionRequest {
        let request = self
            .inner
            .assemble_with_observation(request, workspace, observation)
            .await;
        self.compact_observed(request, Some(observation)).await
    }
}

impl PolicyDrivenCompactionProvider {
    async fn compact_observed(
        &self,
        request: ExecutionRequest,
        observation: Option<&ContextObservation>,
    ) -> ExecutionRequest {
        let before = estimate_tokens(&request).tokens;
        let window = self.windows.of(&request);
        let triggered = match self.policy.evaluate(window, estimate_tokens(&request)) {
            ContextDecision::CompactBeforeRequest { .. } => true,
            ContextDecision::Unavailable { .. } => {
                chars_of(&request.messages) > self.flat_cap(&request, window)
            }
            ContextDecision::Proceed { .. }
            | ContextDecision::ScheduleBackgroundCompaction { .. } => false,
        };
        let telemetry = CompactionTelemetry {
            observer: self.observer.clone(),
            conversation_id: request.messages.first().map(|m| m.id),
            operation_id: MessageId::new(),
            mode: CompactionMode::Standard,
        };
        if let Some(observer) = &self.observer {
            observer.measure(
                &request,
                self.policy,
                window,
                MeasurementStage::BeforeCompaction,
            );
        }
        let operation = match (triggered, observation) {
            (true, Some(observation)) => {
                CompactionOperation::start(observation, CompactionType::Standard, Some(before))
                    .await
            }
            _ => None,
        };
        if triggered {
            telemetry.update(CompactionPhase::Started, Some(before), None);
        }
        let request = self.prepare(request, window);
        let after = estimate_tokens(&request).tokens;
        if triggered {
            let phase = if after < before {
                CompactionPhase::Completed
            } else {
                CompactionPhase::NoChange
            };
            telemetry.update(phase, Some(before), Some(after));
        }
        if let Some(operation) = operation {
            operation.finish(outcome_of(observation), Some(after)).await;
        }
        if let Some(observer) = &self.observer {
            observer.measure(
                &request,
                self.policy,
                window,
                MeasurementStage::AfterCompaction,
            );
        }
        request
    }
}

impl PolicyDrivenCompactionProvider {
    fn prepare(&self, request: ExecutionRequest, window: Option<u64>) -> ExecutionRequest {
        let projected = estimate_tokens(&request);
        match self.policy.evaluate(window, projected) {
            // Soft-limit pressure is a signal for a host to schedule *background* compaction
            // ahead of the next request; this provider has no async background task to hand that
            // off to, so the request proceeds unmodified, as it does below the soft limit.
            ContextDecision::Proceed { .. }
            | ContextDecision::ScheduleBackgroundCompaction { .. } => request,
            ContextDecision::Unavailable { .. } => {
                let cap = self.flat_cap(&request, window);
                self.compact_to_flat_cap(request, cap, window.is_some())
            }
            ContextDecision::CompactBeforeRequest { budget } => {
                self.compact_to_budget(request, projected, budget)
            }
        }
    }
}

impl PolicyDrivenCompactionProvider {
    /// The most characters of history a request may carry when the policy has no budget for it:
    /// the fallback for an unknown window, what half of a tiny one leaves otherwise.
    fn flat_cap(&self, request: &ExecutionRequest, window: Option<u64>) -> usize {
        match window {
            None => self.fallback_max_chars,
            Some(window) => ((window / 2) as usize)
                .saturating_mul(APPROX_CHARS_PER_TOKEN)
                .saturating_sub(fixed_chars(request))
                .max(MIN_MESSAGE_CHARS),
        }
    }

    /// No policy-based sizing is possible, but the payload must not be unbounded, so a flat
    /// character cap applies instead. With `strict`, what is left is shortened to it.
    fn compact_to_flat_cap(
        &self,
        mut request: ExecutionRequest,
        cap: usize,
        strict: bool,
    ) -> ExecutionRequest {
        let total_chars = chars_of(&request.messages);
        if total_chars <= cap {
            return request;
        }
        // There is no policy pressure figure to record.
        let projected_tokens = total_chars / APPROX_CHARS_PER_TOKEN;
        if self.elide_old_results(&mut request) && chars_of(&request.messages) <= cap {
            self.record(projected_tokens, false, 0, request.messages.len());
            return request;
        }
        if !strict && request.messages.len() <= self.keep_recent {
            return request;
        }
        let kept = if strict {
            newest_that_fit(&request.messages, self.keep_recent, cap)
        } else {
            self.keep_recent
        };
        let mut compacted = self.compact_to(request, kept);
        if strict {
            clip_longest(&mut compacted.messages, cap);
        }
        self.record(projected_tokens, false, 0, kept);
        compacted
    }

    /// Tier 1 elides bulky old tool output; if that alone reaches the target no turn is dropped.
    /// Otherwise the oldest messages beyond `keep_recent` go until the rest fits, as in
    /// `TruncatingCompactionProvider` but budgeted from the policy's target.
    fn compact_to_budget(
        &self,
        mut request: ExecutionRequest,
        projected: TokenEstimate,
        budget: ContextBudget,
    ) -> ExecutionRequest {
        let target_tokens = self.policy.target_tokens(budget.input_budget, false);
        let fixed = fixed_chars(&request);
        let message_chars = |tokens: u64| {
            (tokens as usize)
                .saturating_mul(APPROX_CHARS_PER_TOKEN)
                .saturating_sub(fixed)
                .max(MIN_MESSAGE_CHARS)
        };
        let target_chars = message_chars(target_tokens);
        if self.elide_old_results(&mut request) && chars_of(&request.messages) <= target_chars {
            self.record(
                projected.tokens as usize,
                projected.exact,
                budget.pressure_percent,
                request.messages.len(),
            );
            return request;
        }
        let kept = newest_that_fit(&request.messages, self.keep_recent, target_chars);
        let mut compacted = self.compact_to(request, kept);
        // Protected messages and the newest one survive at any size; they must still fit, below
        // the pressure that made this request compact.
        let hard_limit = budget.input_budget * u64::from(self.policy.hard_limit_percent) / 100;
        clip_longest(&mut compacted.messages, message_chars(hard_limit));
        self.record(
            projected.tokens as usize,
            projected.exact,
            budget.pressure_percent,
            kept,
        );
        compacted
    }

    /// Whether any old tool output was elided.
    fn elide_old_results(&self, request: &mut ExecutionRequest) -> bool {
        elide_tool_results(&mut request.messages, self.keep_recent, &self.retention) > 0
    }
}
