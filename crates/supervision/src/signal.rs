//! What the monitor reports.

use serde::{Deserialize, Serialize};

/// How loud a signal is. Ordered: a stop outranks advice, advice a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// A note on the tool result; nothing else happens.
    Note,
    /// The host's supervisor should look at the run (Phase 2: an advisor
    /// call that may steer it).
    Advise,
    /// The run should stop (only workflow attempts use it).
    Stop,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Advise => "advise",
            Self::Stop => "stop",
        }
    }
}

/// The signals the monitor counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    ToolCalls,
    EditsOfOneFile,
    ReadsOfOneFile,
    FailedEdits,
    ChecksWithoutProgress,
    ErrorStreak,
    RepeatedCall,
    TokensSinceEdit,
    /// Decision point: an `update_todos` that dropped the plan.
    TodosCancelled,
    /// Decision point: a proposed final answer whose status is not done.
    FinalNotDone,
    /// Decision point: a workflow task whose build ended unfinished (stopped,
    /// checkpoint, needs_repair) for the second time or more.
    RepeatedBadAttempt,
    /// A note: a file was changed that no live step of the plan names (only
    /// while the plan names files).
    EditOutsidePlan,
}

impl SignalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ToolCalls => "tool_calls",
            Self::EditsOfOneFile => "edits_of_one_file",
            Self::ReadsOfOneFile => "reads_of_one_file",
            Self::FailedEdits => "failed_edits",
            Self::ChecksWithoutProgress => "checks_without_progress",
            Self::ErrorStreak => "error_streak",
            Self::RepeatedCall => "repeated_call",
            Self::TokensSinceEdit => "tokens_since_edit",
            Self::TodosCancelled => "todos_cancelled",
            Self::FinalNotDone => "final_not_done",
            Self::RepeatedBadAttempt => "repeated_bad_attempt",
            Self::EditOutsidePlan => "edit_outside_plan",
        }
    }

    /// A moment the run decides something (to drop its plan, to stop short
    /// of done), as opposed to a counter.
    pub fn is_decision_point(self) -> bool {
        matches!(
            self,
            Self::TodosCancelled | Self::FinalNotDone | Self::RepeatedBadAttempt
        )
    }
}

/// One signal that reached a level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signal {
    pub kind: SignalKind,
    /// What was counted, e.g. `calls`, `reads:src/a.ts`.
    pub key: String,
    pub value: u64,
    pub level: Level,
    /// For a counter, the note the model is shown; for a decision point, a
    /// description for the supervisor (never shown to the model).
    pub message: String,
}

impl Signal {
    /// The note to add to the tool result, if this signal has one.
    pub fn note(&self) -> Option<&str> {
        (!self.kind.is_decision_point()).then_some(self.message.as_str())
    }
}
