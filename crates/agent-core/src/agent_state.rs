//! Durable mutable state owned by an agent.

use std::collections::{HashMap, VecDeque};

use std::sync::Arc;

use rusty_protocol::approaches::{ApproachIndex, CatalogProblem, StepGuides};
use rusty_protocol::backend::ExecutionParams;
use rusty_protocol::commands::{AgentError, AgentOperation, AgentStatus, UserInput};
use rusty_protocol::ids::{AgentId, PermissionId, RunId, Timestamp, ToolCallId};
use rusty_protocol::messages::AgentMessage;
use rusty_protocol::tools::ToolCall;

use crate::behavior::{BehaviorState, CompiledProfile};
use crate::context_state::AgentContextState;

#[derive(Debug, Clone)]
pub struct PendingToolCall {
    pub call: ToolCall,
    pub started_at: Timestamp,
}

#[derive(Debug, Clone)]
pub struct AgentState {
    pub status: AgentStatus,
    pub current_operation: Option<AgentOperation>,
    pub system_prompt: String,
    /// Session-level default model/execution parameters. Updated only via
    /// `AgentCommand::ConfigureExecution`; read by `execution_request()`
    /// when building each `ExecutionRequest`, so a change applies from the
    /// next model request, even within an active run.
    pub execution_params: ExecutionParams,
    /// Lossless canonical history. Compaction only changes the prepared inference view.
    pub messages: Vec<AgentMessage>,
    /// Per-agent inference-context checkpoint and pressure bookkeeping.
    pub context: AgentContextState,
    pub active_run: Option<RunId>,
    /// Tools may finish while the backend is still emitting the current batch.
    /// Do not dispatch another inference until that backend turn has ended.
    pub backend_in_flight: bool,
    /// User inputs admitted while a run is active. Inputs are consumed in FIFO
    /// order once the active run reaches a terminal command boundary.
    pub queued_inputs: VecDeque<UserInput>,
    /// User inputs sent with `Steer` while a run is active. They join the
    /// conversation at the run's next step (before its next model request)
    /// and the run carries on; a run that ends another way drops them.
    pub pending_steers: VecDeque<UserInput>,
    pub pending_tools: HashMap<ToolCallId, PendingToolCall>,
    /// Exact correlation from a permission request to its pending tool call.
    pub pending_permissions: HashMap<PermissionId, ToolCallId>,
    pub children: Vec<AgentId>,
    pub last_error: Option<AgentError>,
    /// Tool calls in a row that timed out. Reset by any other tool result;
    /// reaching `MAX_CONSECUTIVE_TOOL_TIMEOUTS` fails the run so a step's
    /// retry policy can take over instead of the model looping on a hung tool.
    pub consecutive_tool_timeouts: u32,
    /// Monotonic source for IDs and timestamps created by deterministic transitions.
    pub transition_sequence: u64,
    /// Nesting depth in the agent tree: zero for a root agent,
    /// parent depth plus one for a child. Read-only from the core's
    /// perspective; the runtime supervisor enforces depth limits.
    pub depth: u32,
    /// Active behavior profile and this run's counters.
    pub behavior: BehaviorState,
    /// A switch requested while a run is active (by a rule or the host),
    /// with the library it brings; applied before the next model request.
    pub pending_profile: Option<(
        std::sync::Arc<CompiledProfile>,
        std::sync::Arc<crate::behavior::ProfileRegistry>,
    )>,
    /// The approach guides this agent can be given.
    pub approaches: ApproachState,
}

/// The guides of the current run and any newer catalog waiting for the next
/// one. Not persisted: the host sends the catalog before each run, and a
/// child gets its parent's.
#[derive(Debug, Clone, Default)]
pub struct ApproachState {
    /// The guides and settings of this run. Fixed while a run is active.
    pub index: Arc<ApproachIndex>,
    /// A catalog the host sent, applied when the next run starts.
    pub pending: Option<(Arc<ApproachIndex>, Vec<CatalogProblem>)>,
    /// The guides a workflow step's first message carries, recorded as
    /// delivered when the next run starts.
    pub pending_step: Option<StepGuides>,
    /// Signals raised where no message could carry a guide (a model
    /// request's usage), matched at the next tool result.
    pub held_signals: Vec<String>,
    /// Signals raised by a proposed final answer, matched when the answer
    /// is sent back; dropped if the run ends.
    pub held_final: Vec<String>,
}

impl ApproachState {
    /// Whether the harness delivers guides on its own (triggers and steps).
    pub fn host_delivery(&self) -> bool {
        self.index.settings.host_delivery && !self.index.is_empty()
    }
}
