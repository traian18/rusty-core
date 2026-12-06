//! Event types for the harness protocol.
//!
//! This module defines [`EventVisibility`], [`AgentEventEnvelope`], [`AgentEvent`],
//! and [`AgentOutcome`] — the observable events that an agent emits throughout
//! its lifecycle.  Events are wrapped in an envelope that carries routing and
//! ordering metadata.

use serde::{Deserialize, Serialize};

use crate::approaches::{
    ApproachSource, CatalogProblem, DeliveryTrigger, RunOutcomeKind, WithheldReason,
};
use crate::commands::{AgentError, AgentStatus};
use crate::effects::PermissionRequest;
use crate::ids::{AgentId, EventId, MessageId, RequestId, RunId, SessionId, Timestamp, ToolCallId};
use crate::tools::{ToolCall, ToolProgress, ToolResultSummary};
use crate::usage::AgentUsageSnapshot;

// ---------------------------------------------------------------------------
// EventVisibility
// ---------------------------------------------------------------------------

/// Controls which audience an event is visible to.
///
/// - [`User`](EventVisibility::User) — visible to end-users (shown in the UI).
/// - [`Developer`](EventVisibility::Developer) — visible to developers/extensions.
/// - [`Internal`](EventVisibility::Internal) — used for telemetry and logging only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventVisibility {
    /// Visible to end-users (shown in the UI).
    User,
    /// Visible to developers/extensions.
    Developer,
    /// Used for telemetry and logging only.
    Internal,
}

// ---------------------------------------------------------------------------
// AgentOutcome
// ---------------------------------------------------------------------------

/// The final result of an agent run or child-agent execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AgentOutcome {
    /// Agent completed its work successfully.
    Success,
    /// Agent was cancelled before completing.
    Cancelled,
    /// Agent encountered an unrecoverable error.
    Failed,
}

/// Availability of the final request's context estimate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextAvailability {
    /// An estimate and its input budget are available.
    Available {
        estimated_input_tokens: u64,
        input_budget: u64,
        model_window: u64,
        remaining_input_tokens: u64,
        usage_percent: u16,
    },
    /// An estimate cannot be reported for the given reason.
    Unavailable { reason: ContextUnavailableReason },
}

/// Why a context estimate is unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextUnavailableReason {
    UnknownModelWindow,
    UnusableInputBudget,
    ModelWindowMismatch,
}

/// The kind of compaction operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionType {
    Standard,
    BackgroundSummary,
}

/// The result of a compaction operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionOutcome {
    Success,
    Failure,
    Cancelled,
}

// ---------------------------------------------------------------------------
// AgentEventEnvelope
// ---------------------------------------------------------------------------

/// A fully qualified event emitted by an agent.
///
/// Every observable occurrence in the harness is wrapped in this envelope,
/// providing routing metadata (`session_id`, `agent_id`, `parent_agent_id`),
/// temporal context (`timestamp`, `run_id`), and ordering primitives.
///
/// ## Ordering
///
/// [`agent_sequence`](AgentEventEnvelope::agent_sequence) and
/// [`session_sequence`](AgentEventEnvelope::session_sequence) are **monotonic
/// counters** that clients should use to order events from a single agent or
/// session.  Do **not** rely on timestamps alone for ordering, especially
/// when multiple agents are executing concurrently — two events from different
/// agents may have identical timestamps but a well-defined causal order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentEventEnvelope {
    /// Unique identifier for this event (enables deduplication and replay).
    pub event_id: EventId,
    /// The session this event belongs to.
    pub session_id: SessionId,
    /// The agent that produced this event.
    pub agent_id: AgentId,
    /// The parent agent of the producing agent, if any (root agents have `None`).
    pub parent_agent_id: Option<AgentId>,
    /// The run this event is associated with, if any.
    pub run_id: Option<RunId>,
    /// Monotonic counter scoped to the producing agent.  Strictly increasing
    /// per agent — used to order events emitted by the same agent.
    pub agent_sequence: u64,
    /// Monotonic counter scoped to the entire session.  Present on events
    /// that flow through the session bus; `None` for agent-local events that
    /// have not yet been committed to the session stream.
    pub session_sequence: Option<u64>,
    /// Wall-clock timestamp of when the event was produced.
    pub timestamp: Timestamp,
    /// Controls which audience this event is visible to.
    pub visibility: EventVisibility,
    /// The event payload.
    pub event: AgentEvent,
}

// ---------------------------------------------------------------------------
// AgentEvent
// ---------------------------------------------------------------------------

/// The payload of an event emitted by an agent.
///
/// Each variant represents a distinct occurrence in the agent's lifecycle:
/// state transitions, backend interactions, tool calls, permission requests,
/// child-agent activity, and final outcomes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AgentEvent {
    /// Opt-in diagnostic at the common dispatch boundary. Never durable in
    /// the session store; hosts must redact before persisting trajectories.
    ModelRequestPrepared {
        request: Box<crate::backend::ExecutionRequest>,
    },
    /// The agent's status changed (e.g. `Idle` → `PreparingContext`).
    StateChanged {
        /// The previous status.
        from: AgentStatus,
        /// The new status.
        to: AgentStatus,
    },

    /// A new run was started on this agent.
    RunStarted {
        /// The identifier of the newly created run.
        run_id: RunId,
    },

    /// A request was sent to the execution backend.
    BackendRequestStarted {
        /// The identifier of the backend request.
        request_id: RequestId,
    },

    /// A context-producing request began, ordered within its agent.
    ContextRequestStarted {
        request_id: RequestId,
        request_start_order: u64,
        model: Option<String>,
    },

    /// Final assembled request estimate. Publishers set both flags to false.
    ContextUpdated {
        request_id: RequestId,
        request_start_order: u64,
        model: Option<String>,
        availability: ContextAvailability,
        compaction_started: bool,
        compaction_ended: bool,
    },

    /// Compaction began. Publishers use a unique UUID-formatted operation ID,
    /// set flags to (true, false), and omit background measurements.
    CompactionStarted {
        request_id: RequestId,
        request_start_order: u64,
        operation_id: String,
        compaction_type: CompactionType,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_estimated_input_tokens: Option<u64>,
        compaction_started: bool,
        compaction_ended: bool,
    },

    /// Compaction finished. Publishers set flags to (false, true), omit
    /// background measurements, and omit the after count unless successful.
    CompactionFinished {
        request_id: RequestId,
        request_start_order: u64,
        operation_id: String,
        compaction_type: CompactionType,
        outcome: CompactionOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_estimated_input_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_estimated_input_tokens: Option<u64>,
        compaction_started: bool,
        compaction_ended: bool,
    },

    /// The backend started producing a new assistant message.
    AssistantMessageStarted {
        /// The identifier of the assistant message.
        message_id: MessageId,
    },

    /// A text delta was received from the streaming backend for
    /// an in-progress assistant message.
    AssistantTextDelta {
        /// The message being streamed.
        message_id: MessageId,
        /// The incremental text chunk.
        delta: String,
    },

    /// A reasoning/thinking delta was received from the backend.
    ReasoningDelta {
        /// The message being streamed.
        message_id: MessageId,
        /// The incremental reasoning chunk.
        delta: String,
    },

    /// An assistant message finished streaming.
    AssistantMessageCompleted {
        /// The identifier of the completed message.
        message_id: MessageId,
    },

    /// The model requested a tool call.
    ToolCallRequested {
        /// The tool call details.
        call: ToolCall,
    },

    /// A tool call execution has started.
    ToolCallStarted {
        /// The identifier of the tool call being executed.
        call_id: ToolCallId,
    },

    /// Progress update for a long-running tool call.
    ToolCallProgress {
        /// The identifier of the tool call.
        call_id: ToolCallId,
        /// The current progress of the tool execution.
        progress: ToolProgress,
    },

    /// A tool call completed successfully.
    ToolCallCompleted {
        /// The identifier of the completed tool call.
        call_id: ToolCallId,
        /// A summary of the tool's result.
        result: ToolResultSummary,
    },

    /// The agent is waiting for a user permission decision.
    PermissionRequested {
        /// The permission request that needs resolution.
        request: PermissionRequest,
    },

    /// A request's cacheable prefix (system prompt, tools) differs from the
    /// previous request of the same run, so a provider's prompt cache cannot
    /// reuse it. Diagnostic only; never durable.
    PromptPrefixChanged {
        run_id: RunId,
        request_id: RequestId,
        /// `"system_prompt"` and/or `"tools"`.
        changed: Vec<String>,
    },

    /// An update on the agent's token usage and cost.
    UsageUpdated {
        /// A snapshot of the agent's current usage.
        usage: AgentUsageSnapshot,
    },

    /// A child agent was spawned.
    ChildAgentSpawned {
        /// The identifier of the child agent.
        agent_id: AgentId,
        /// The parent's `agent.spawn` tool call that created this child, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_call_id: Option<ToolCallId>,
    },

    /// A child agent completed its run.
    ChildAgentCompleted {
        /// The identifier of the child agent.
        agent_id: AgentId,
        /// The outcome of the child's run.
        outcome: AgentOutcome,
        /// Why the child failed, when it did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },

    /// The agent encountered an unrecoverable error.
    Failed {
        /// Details about the error.
        error: AgentError,
    },

    /// The agent completed its run with the given outcome.
    Completed {
        /// The final outcome of the run.
        outcome: AgentOutcome,
    },

    /// A behavior profile rule fired.
    BehaviorRuleFired {
        /// The active profile, as `id@revision`.
        profile: String,
        rule_id: String,
        /// The loop event, e.g. `PreToolUse`.
        event: String,
        /// The action taken, e.g. `deny` or `inject`.
        action: String,
    },

    /// Harness-authored context was added for the model.
    ContextInjected {
        /// What produced it, e.g. `profile:reviewer@2 rule:test-after-edit`.
        source: String,
        /// `with_result`, `next_request`, or `persistent`.
        placement: String,
        /// Length of the injected text in characters.
        chars: u64,
    },

    /// The harness refused a tool call before execution.
    ToolCallDenied {
        call_id: ToolCallId,
        /// The rule that denied it; `None` for scope or limit denials.
        rule_id: Option<String>,
        reason: String,
    },

    /// The completion gate checked a proposed final answer.
    CompletionGateEvaluated {
        /// Evaluation number within the run, starting at 1.
        attempt: u32,
        passed: bool,
        /// `true` when the rejection was sent back and the run continues.
        continuing: bool,
        /// Ids of the checks that failed. With `passed: true` these are
        /// checks waived because the gate ran out of continuations.
        failed_checks: Vec<String>,
    },

    /// The agent's behavior profile changed.
    ProfileChanged {
        /// Previous profile, as `id@revision`.
        from: String,
        /// New profile, as `id@revision`.
        to: String,
    },

    /// The run monitor (`rusty-supervision`) saw a signal reach a level:
    /// a counter (calls, failed edits, tokens since the last edit, ...) or a
    /// decision point (a dropped plan, a final answer that is not done).
    SupervisionSignal {
        /// The signal, e.g. `failed_edits` or `todos_cancelled`.
        signal: String,
        /// What was counted, e.g. `reads:src/a.ts`.
        key: String,
        value: u64,
        /// `note`, `advise` or `stop`.
        level: String,
        /// For a counter, the note added to the tool result; for a decision
        /// point, a description for the supervisor (the model never sees it).
        message: String,
        decision_point: bool,
    },

    /// A message the user sent with `Steer` while the run was working joined
    /// the conversation: the run's next model request includes it.
    UserInputDelivered { message_id: MessageId, text: String },

    /// The supervisor reviewed the run. `steer`, `replan` and `blocked`
    /// advice is shown in the chat as the supervisor's message.
    SupervisorAdvised {
        /// The signal that asked for the review.
        signal: String,
        /// `on_track`, `steer`, `replan`, `blocked` or `error`.
        verdict: String,
        message: String,
        /// The run waited for it (a decision point at a final answer).
        blocking: bool,
    },

    /// A run's approach guide catalog was built (at run start, after any
    /// refresh): how many guides are in scope and which files failed.
    ApproachCatalogReady {
        guides: u32,
        problems: Vec<CatalogProblem>,
    },

    /// An approach guide reached the model.
    ApproachGuideDelivered {
        id: String,
        version: u32,
        source: ApproachSource,
        trigger: DeliveryTrigger,
        /// What fired it: the signal or `rule:path` for host deliveries, the
        /// step id for a workflow step, empty for a model load.
        detail: String,
        /// Approximate size of `text` in tokens.
        tokens: u32,
        /// A helper model shortened it for the situation.
        condensed: bool,
        /// Exactly what the model received.
        text: String,
    },

    /// A matching approach guide was not delivered.
    ApproachGuideWithheld {
        id: String,
        trigger: DeliveryTrigger,
        reason: WithheldReason,
    },

    /// How a run that received a guide ended, one per delivery, emitted when
    /// the run settles.
    ApproachGuideOutcome {
        id: String,
        version: u32,
        /// Hash of the delivered body, so edits within a version show.
        hash: String,
        trigger: DeliveryTrigger,
        model: Option<String>,
        outcome: RunOutcomeKind,
        /// Checks (builds, tests) that failed after the delivery.
        failed_checks_after: u32,
        /// Monitor signals raised after the delivery.
        signals_after: u32,
    },
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;
