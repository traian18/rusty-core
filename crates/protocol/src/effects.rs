//! Serializable effects produced by the deterministic agent core.

use serde::{Deserialize, Serialize};

use crate::backend::{BackendReference, ExecutionParams, ExecutionRequest};
use crate::commands::AgentResult;
use crate::events::{AgentEvent, AgentEventEnvelope};
use crate::ids::{AgentId, PermissionId, RunId, ToolCallId, ToolId};
use crate::tools::{AgentToolset, PermissionMode, ToolCall};
use crate::usage::AgentBudget;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolRequest {
    pub call: ToolCall,
    pub permission: PermissionMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionRequest {
    pub id: PermissionId,
    pub tool_call: ToolCall,
    pub agent_id: AgentId,
}

/// A mutation to be applied to a session's durable store.
///
/// This is the minimal, self-contained payload shape that the deterministic
/// core emits via [`AgentEffect::Persist`]. It is defined directly in the
/// protocol crate so the core never depends on a concrete store
/// implementation. The `rusty-session-store` crate is responsible for
/// converting these shapes into its own `DurableSessionEvent` /
/// `DurableSessionSnapshot` types before writing them (spec §59).
// Nearly every mutation is an `AppendEvent` (one per session event), so
// boxing the large variant would add an allocation per event and save nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SessionMutation {
    /// Append a fully-qualified agent event to the durable session history.
    ///
    /// The envelope carries the event payload plus all routing/ordering
    /// metadata (`session_id`, `agent_id`, `session_sequence`, etc.)
    /// required to reconstruct a `DurableSessionEvent` on the store side.
    AppendEvent(AgentEventEnvelope),

    /// Persist a serialized session snapshot.
    ///
    /// The payload is an opaque, self-contained JSON value (typically the
    /// serialized form of the store's `DurableSessionSnapshot`) so the
    /// protocol does not depend on the store's concrete snapshot type.
    SaveSnapshot(serde_json::Value),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BackendPolicy {
    Inherit,
    Explicit(BackendReference),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ToolInheritance {
    InheritAll,
    Subset(Vec<ToolId>),
    Replace(AgentToolset),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspacePolicy {
    Inherit,
    ReadOnly,
    Snapshot,
    NewWorktree,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpawnMode {
    AwaitResult,
    Concurrent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpawnAgentSpec {
    pub role: Option<String>,
    pub backend: BackendPolicy,
    pub tools: ToolInheritance,
    pub workspace: WorkspacePolicy,
    pub budget: AgentBudget,
    pub mode: SpawnMode,
    /// M5: the child's initial prompt, sent as a `StartRun` immediately
    /// after the child is registered (before an `AwaitResult` spawn blocks
    /// on the child's completion). `None` preserves the pre-M5 behavior:
    /// the child is created idle and something else (Rust orchestration
    /// code) is responsible for sending it a command later — this is what
    /// every construction site before M5 already did by hand via
    /// `AgentSupervisor::child_commands`.
    #[serde(default)]
    pub task: Option<String>,
    /// M5: execution-param overrides (model, max_tokens, temperature, ...)
    /// applied to the child at construction, before its first run — the
    /// same mechanism `SessionCommand::ConfigureExecution` already applies
    /// to an existing agent (`AgentState::execution_params`), just set
    /// up-front instead of after. This is deliberately *not* routed through
    /// `BackendPolicy::Explicit`: that path re-creates an entirely new
    /// backend instance via `IntegrationRegistry::create`, which expects
    /// each integration's own native config shape (API key, base URL, ...),
    /// not a serialized `BackendReference` — so it only actually works
    /// against a test double whose `create()` ignores its config argument,
    /// never against a real registered integration. Overriding just the
    /// *model* on the child's otherwise-inherited backend needs no new
    /// backend instance at all — the existing `ExecutionParams.model` /
    /// `GenericModelBackend` plumbing already forwards it correctly (M4).
    /// Left `Default::default()` (i.e. every field unset) preserves the
    /// pre-this-field behavior: nothing overridden, same as before it
    /// existed.
    #[serde(default)]
    pub execution_params: ExecutionParams,
    /// The `agent.spawn` tool call that requested this child, when it came
    /// from one; echoed on `ChildAgentSpawned` so hosts can attribute the
    /// child's work (and model) to that call.
    #[serde(default)]
    pub origin_tool_call_id: Option<crate::ids::ToolCallId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AgentEffect {
    ExecuteBackend {
        request: ExecutionRequest,
    },
    ExecuteTool {
        request: ToolRequest,
    },
    /// Requests the spawning of a child agent.
    ///
    /// The runtime resolves this through the session's `AgentSupervisor`.
    SpawnAgent {
        spec: SpawnAgentSpec,
    },
    RequestPermission {
        request: PermissionRequest,
    },
    CancelBackend {
        run_id: RunId,
    },
    CancelTool {
        call_id: ToolCallId,
    },
    CancelChild {
        agent_id: AgentId,
    },
    Persist {
        mutation: SessionMutation,
    },
    Emit {
        event: AgentEvent,
    },
    FinishRun {
        result: AgentResult,
    },
    /// Run the completion gate's evaluator checks (tool or model) and report
    /// back with `AgentCommand::CompletionEvaluated`.
    EvaluateCompletion {
        request: CompletionEvaluationRequest,
    },
    /// Abandon any in-flight completion evaluation for `run_id`, and any
    /// supervisor advice for it.
    CancelEvaluation {
        run_id: RunId,
    },
    /// Ask the run's own model for the supervisor's advice (see
    /// [`AdviceRequest`]) and report back with `AgentCommand::AdviceReady`.
    Advise {
        request: AdviceRequest,
    },
}

/// One supervisor review of a run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdviceRequest {
    pub run_id: RunId,
    /// Increments per advice within a run; advice for an older one is ignored.
    pub attempt: u32,
    /// Whether the run waits for the advice (a decision point at a proposed
    /// final answer) or goes on meanwhile (a counter signal).
    pub blocking: bool,
    /// The signal that asked for it, e.g. `final_not_done`.
    pub signal: String,
    /// The run's own next request (system prompt, history and tools, so the
    /// provider's prompt cache applies) with the supervisor's question
    /// appended to its tail.
    pub execution: crate::backend::ExecutionRequest,
}

/// Evaluator checks for one completion attempt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionEvaluationRequest {
    pub run_id: RunId,
    /// Increments per evaluation within a run; verdicts for an older attempt
    /// are ignored.
    pub attempt: u32,
    pub checks: Vec<CompletionCheckSpec>,
    /// The final assistant text the model proposed as its answer.
    pub final_response: String,
    /// The most recent transcript messages, for evaluators that need context.
    pub transcript: Vec<crate::messages::AgentMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionCheckSpec {
    pub id: String,
    /// The evaluator definition (`rusty_agent_core::behavior::EvaluatorSpec`).
    pub evaluator: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::EventVisibility;
    use crate::ids::{EventId, SessionId, Timestamp};

    #[test]
    fn inheritance_variants_are_serializable() {
        let value = ToolInheritance::Subset(vec![ToolId::new()]);
        let json = serde_json::to_string(&value).expect("serialize inheritance");
        let _: ToolInheritance = serde_json::from_str(&json).expect("deserialize inheritance");
    }

    #[test]
    fn policy_enums_round_trip() {
        for policy in [WorkspacePolicy::Inherit, WorkspacePolicy::ReadOnly] {
            let json = serde_json::to_string(&policy).expect("serialize policy");
            assert_eq!(
                serde_json::from_str::<WorkspacePolicy>(&json).unwrap(),
                policy
            );
        }
    }

    /// Helper: build a minimal fully-qualified event envelope for testing.
    fn envelope_for(event: AgentEvent) -> AgentEventEnvelope {
        AgentEventEnvelope {
            event_id: EventId::new(),
            session_id: SessionId::new(),
            agent_id: crate::ids::AgentId::new(),
            parent_agent_id: None,
            run_id: None,
            agent_sequence: 0,
            session_sequence: None,
            timestamp: Timestamp::now(),
            visibility: EventVisibility::User,
            event,
        }
    }

    #[test]
    fn session_mutation_append_event_round_trip() {
        let mutation = SessionMutation::AppendEvent(envelope_for(AgentEvent::RunStarted {
            run_id: RunId::new(),
        }));
        let json = serde_json::to_string(&mutation).expect("serialize append mutation");
        let deserialized: SessionMutation =
            serde_json::from_str(&json).expect("deserialize append mutation");
        match deserialized {
            SessionMutation::AppendEvent(envelope) => {
                assert!(matches!(envelope.event, AgentEvent::RunStarted { .. }));
            }
            other => panic!("expected AppendEvent, got {other:?}"),
        }
    }

    #[test]
    fn session_mutation_save_snapshot_round_trip() {
        let mutation = SessionMutation::SaveSnapshot(serde_json::json!({
            "session_id": "s1",
            "status": "Running",
        }));
        let json = serde_json::to_string(&mutation).expect("serialize snapshot mutation");
        let deserialized: SessionMutation =
            serde_json::from_str(&json).expect("deserialize snapshot mutation");
        match deserialized {
            SessionMutation::SaveSnapshot(payload) => {
                assert_eq!(payload["status"], "Running");
            }
            other => panic!("expected SaveSnapshot, got {other:?}"),
        }
    }
}
