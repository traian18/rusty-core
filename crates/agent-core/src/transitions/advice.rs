//! The supervisor: when the run monitor reports advice-level signals, the
//! run's own model reviews the run and may steer it.
//!
//! - A counter signal (2M tokens since an edit, 12 failed edits, ...) asks
//!   for a background review: the run goes on, and a steer reaches it with
//!   its next tool result.
//! - A decision point at a final answer (its status is not done, or the run
//!   dropped its plan) asks for a blocking review: the answer waits, as for
//!   the completion gate, and a steer sends it back with the supervisor's
//!   message instead of letting the run give up.
//!
//! The review request is the run's own next request (same system prompt,
//! history, tools and model) with the question appended to its tail, so the
//! provider's prompt cache covers almost all of it.

use rusty_protocol::{
    backend::ExecutionRequest,
    commands::{Advice, AdviceVerdict, AgentStatus},
    effects::{AdviceRequest, AgentEffect},
    events::AgentEvent,
    ids::RunId,
    messages::{AgentMessage, ContentBlock, MessageRole},
    usage::{AgentUsageSnapshot, UsageRecord},
};

use super::turn::append_to_request_tail;
use crate::agent::Agent;
use crate::behavior::{
    system_reminder, PendingAdvice, ADVICE_COOLDOWN_CALLS, MAX_ADVICE_PER_RUN, MAX_ADVICE_SENDBACKS,
};

/// `params.provider_options.rusty.purpose` of every supervisor request.
pub const SUPERVISOR_PURPOSE: &str = "supervisor";

const SOURCE: &str = "supervisor";

/// What the run is told after a `replan`.
const REPLAN_STEP: &str = "First rewrite your todo list with update_todos: one step per change, each naming the files it reads or changes. Then continue with the first open step.";

/// `provider_options.rusty.auto_mode`: the IDE's Auto mode is on, so nobody
/// answers the run. The supervisor may then decide what the user would.
pub const AUTO_MODE_OPTION: &str = "auto_mode";

/// What the run is told after a `decide`.
const DECIDE_STEP: &str = "Go on with this decision without asking again. In your final answer, list it under \"Decided in Auto mode\" with its reason, so the user can review it later.";

fn question(signal: &str, why: &str, auto: bool) -> String {
    let (verdicts, decide) = if auto {
        (
            r#""on_track" | "steer" | "replan" | "decide" | "blocked""#,
            "- decide: Auto mode is on, so the user is away and will not answer. The run stops on, or asks for, a choice the user would normally make (an approach, a name, a scope question, which of two fixes). Take the option the run recommended (its question marks one); when it recommended none, make the choice from the evidence in the conversation, proposing concrete values rather than asking for them. Say it, with its reason in one sentence, addressed to the run.\n- blocked: only what nobody but the user can supply: credentials, keys or access, payment or money, or an irreversible action outside the workspace (deleting data, publishing, sending messages). Say what is needed.\n",
        )
    } else {
        (
            r#""on_track" | "steer" | "replan" | "blocked""#,
            "- blocked: it cannot go on without the user (missing access or credentials, a decision only the user can make). Say what is needed.\n",
        )
    };
    format!(
        r#"<supervisor_review signal="{signal}">
You are now this run's supervisor, not its worker: do not call tools. Review the conversation above against the user's request and the current todo list.
Why you are asked: {why}
Reply with one JSON object and nothing else: {{"verdict": {verdicts}, "message": "..."}}
- on_track: the run is making real progress, or it is right to stop where it is. Leave message empty.
- steer: the run drifted, loops, or is stopping early although it can go on. In two to four sentences addressed to the run, name the concrete next step: the file, the change, the check.
- replan: the plan no longer fits the work. Say what the steps should be; the run will rewrite its todo list.
{decide}The size of the remaining work, many files, or failing tests are not blockers: prefer steer.
</supervisor_review>"#
    )
}

impl Agent {
    /// Whether the IDE's Auto mode is on for this run (see [`AUTO_MODE_OPTION`]).
    fn auto_mode(&self) -> bool {
        self.state.execution_params.provider_options["rusty"][AUTO_MODE_OPTION] == true
    }

    /// Whether the supervisor may review this run now.
    fn may_advise(&self) -> bool {
        let run = &self.state.behavior.run;
        self.monitor_enabled()
            && !run.final_turn
            && run.advice.pending.is_none()
            && run.advice.attempts < MAX_ADVICE_PER_RUN
    }

    /// A counter signal at the advise level: review in the background, now
    /// or once the turn's tool calls are all answered, unless a review ran
    /// in the last few calls.
    pub(super) fn want_background_advice(&mut self, signal: &str, why: &str) {
        let calls = self.state.behavior.run.tool_calls;
        let advice = &mut self.state.behavior.run.advice;
        let recent = advice
            .last_at_call
            .is_some_and(|at| calls < at.saturating_add(ADVICE_COOLDOWN_CALLS));
        if !recent && advice.wanted.is_none() {
            advice.wanted = Some((signal.to_owned(), why.to_owned()));
        }
    }

    /// Starts the background review the run wanted, once every tool call of
    /// the turn has its result (a request with unanswered calls is invalid).
    pub(super) fn start_wanted_advice(&mut self, run_id: RunId) -> Option<AgentEffect> {
        if !self.state.pending_tools.is_empty() || !self.may_advise() {
            return None;
        }
        let (signal, why) = self.state.behavior.run.advice.wanted.take()?;
        let calls = self.state.behavior.run.tool_calls;
        self.state.behavior.run.advice.last_at_call = Some(calls);
        Some(self.advise(run_id, &signal, &why, false, String::new()))
    }

    /// At a proposed final answer: a pending steer sends the answer back at
    /// once; a decision point (an answer that is not done, a dropped plan)
    /// holds it for a blocking review. `None` lets the answer go on to the
    /// completion gate.
    pub(super) fn supervise_final_answer(
        &mut self,
        run_id: RunId,
        summary: &str,
        not_done: Option<String>,
    ) -> Option<Vec<AgentEffect>> {
        if !self.monitor_enabled() || self.state.behavior.run.final_turn {
            return None;
        }
        let run = &mut self.state.behavior.run;
        if run.advice.sendbacks >= MAX_ADVICE_SENDBACKS {
            return None;
        }
        if let Some(steer) = run.advice.steer.take() {
            return Some(self.send_back_on_advice(run_id, &steer));
        }
        let why = match (not_done, std::mem::take(&mut run.advice.plan_dropped)) {
            (Some(why), _) => why,
            (None, true) => {
                "The run cancelled most of its plan and is now proposing its final answer.".into()
            }
            (None, false) => return None,
        };
        if !self.may_advise() {
            return None;
        }
        let effect = self.advise(run_id, "final_answer", &why, true, summary.to_owned());
        let from = self.state.status;
        self.state.status = AgentStatus::Verifying;
        Some(vec![
            Self::state_changed(from, AgentStatus::Verifying),
            effect,
        ])
    }

    fn advise(
        &mut self,
        run_id: RunId,
        signal: &str,
        why: &str,
        blocking: bool,
        summary: String,
    ) -> AgentEffect {
        let advice = &mut self.state.behavior.run.advice;
        advice.attempts += 1;
        let attempt = advice.attempts;
        advice.pending = Some(PendingAdvice {
            attempt,
            blocking,
            signal: signal.to_owned(),
            summary,
        });
        let execution = self.review_request(run_id, &question(signal, why, self.auto_mode()));
        AgentEffect::Advise {
            request: AdviceRequest {
                run_id,
                attempt,
                blocking,
                signal: signal.to_owned(),
                execution,
            },
        }
    }

    /// The run's next request as it stands, with `question` at its tail.
    /// Unlike a turn's request it changes nothing in the run.
    fn review_request(&mut self, run_id: RunId, question: &str) -> ExecutionRequest {
        let profile = self.state.behavior.profile.clone();
        let mut params = profile.execution_params(&self.state.execution_params);
        params.response_format = None;
        set_purpose(&mut params.provider_options);
        let system_prompt =
            profile.system_prompt(&self.state.system_prompt, params.model.as_deref());
        let mut messages = self.state.messages.clone();
        match messages.last() {
            Some(last) if last.role == MessageRole::Tool => {
                append_to_request_tail(&mut messages, question)
            }
            _ => messages.push(AgentMessage {
                id: self.next_message_id(),
                role: MessageRole::User,
                content: vec![ContentBlock::Text {
                    text: question.to_owned(),
                }],
                created_at: self.next_timestamp(),
            }),
        }
        ExecutionRequest {
            request_id: self.next_request_id(),
            run_id,
            system_prompt,
            messages,
            tools: self.offered_tools(),
            extended_thinking: params.extended_thinking.unwrap_or(false),
            params,
        }
    }

    /// The supervisor's advice came back.
    pub(super) fn advice_ready(
        &mut self,
        run_id: RunId,
        attempt: u32,
        advice: Advice,
        usage: Option<UsageRecord>,
    ) -> Vec<AgentEffect> {
        let mut effects = Vec::new();
        if let Some(record) = usage {
            self.usage.records.push(record);
            effects.push(AgentEffect::Emit {
                event: AgentEvent::UsageUpdated {
                    usage: AgentUsageSnapshot {
                        agent_id: self.id.to_string(),
                        model: self.state.execution_params.model.clone(),
                        metrics: self.usage.self_metrics(),
                        timestamp: self.next_timestamp().to_rfc3339(),
                    },
                },
            });
        }
        let current = self
            .state
            .behavior
            .run
            .advice
            .pending
            .as_ref()
            .is_some_and(|pending| pending.attempt == attempt);
        if self.state.active_run != Some(run_id) || !current {
            return effects;
        }
        let pending = self
            .state
            .behavior
            .run
            .advice
            .pending
            .take()
            .expect("current");
        effects.push(AgentEffect::Emit {
            event: AgentEvent::SupervisorAdvised {
                signal: pending.signal.clone(),
                verdict: advice.verdict.as_str().to_owned(),
                message: advice.message.clone(),
                blocking: pending.blocking,
            },
        });
        let steer = steer_text(&advice, self.auto_mode());
        if !pending.blocking {
            if steer.is_some() {
                self.state.behavior.run.advice.steer = steer;
            }
            return effects;
        }
        if self.state.status != AgentStatus::Verifying {
            return effects;
        }
        match steer {
            Some(steer) => effects.extend(self.send_back_on_advice(run_id, &steer)),
            None => effects.extend(self.propose_completion(run_id, pending.summary)),
        }
        effects
    }

    /// Sends the final answer back with the supervisor's message, and asks again.
    fn send_back_on_advice(&mut self, run_id: RunId, steer: &str) -> Vec<AgentEffect> {
        self.state.behavior.run.advice.sendbacks += 1;
        let id = self.next_message_id();
        let created_at = self.next_timestamp();
        self.state.messages.push(AgentMessage {
            id,
            role: MessageRole::User,
            content: vec![ContentBlock::Text {
                text: system_reminder(SOURCE, steer),
            }],
            created_at,
        });
        let mut effects = match self.begin_turn() {
            Ok(effects) => effects,
            Err(failure) => return failure,
        };
        let from = self.state.status;
        self.state.status = AgentStatus::WaitingForBackend;
        let request = self.execution_request(run_id);
        effects.push(Self::state_changed(from, AgentStatus::WaitingForBackend));
        effects.push(AgentEffect::ExecuteBackend { request });
        effects
    }

    /// A background steer, added to a tool result as it is recorded.
    pub(super) fn take_background_steer(&mut self) -> Option<String> {
        self.state.behavior.run.advice.steer.take()
    }
}

/// What the run is told for advice that steers it; `None` for the rest. A
/// `decide` outside Auto mode was not offered, and stands like `blocked`.
fn steer_text(advice: &Advice, auto: bool) -> Option<String> {
    let message = advice.message.trim();
    match advice.verdict {
        AdviceVerdict::Steer if !message.is_empty() => {
            Some(format!("The supervisor reviewed the run: {message}"))
        }
        AdviceVerdict::Replan => Some(format!(
            "The supervisor reviewed the run: the plan no longer fits. {message}\n\n{REPLAN_STEP}"
        )),
        AdviceVerdict::Decide if auto && !message.is_empty() => Some(format!(
            "Auto mode is on and the user will not answer, so the supervisor decided for them: {message}\n\n{DECIDE_STEP}"
        )),
        _ => None,
    }
}

fn set_purpose(options: &mut serde_json::Value) {
    if !options.is_object() {
        *options = serde_json::json!({});
    }
    let rusty = options
        .as_object_mut()
        .expect("object")
        .entry("rusty")
        .or_insert_with(|| serde_json::json!({}));
    if let Some(rusty) = rusty.as_object_mut() {
        rusty.insert("purpose".into(), SUPERVISOR_PURPOSE.into());
    }
}
