//! The supervisor's bookkeeping for one run: which advice is in flight, how
//! much was asked, and what it said that the run has not heard yet.

use serde::{Deserialize, Serialize};

/// Advice requests per run, all kinds together.
pub const MAX_ADVICE_PER_RUN: u32 = 6;
/// Times a final answer may be sent back on the supervisor's advice per run.
pub const MAX_ADVICE_SENDBACKS: u32 = 2;
/// Tool calls between two background reviews, so one stuck stretch is
/// reviewed once, not at every signal it trips.
pub const ADVICE_COOLDOWN_CALLS: u32 = 15;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AdviceState {
    /// Advice requested in this run; identifies the current one.
    pub attempts: u32,
    /// The advice in flight, if any.
    pub pending: Option<PendingAdvice>,
    /// Final answers sent back on the supervisor's advice.
    pub sendbacks: u32,
    /// Tool calls the run had made when the last background review started.
    pub last_at_call: Option<u32>,
    /// A counter signal that asked for a review while tool calls were still
    /// running (the request would have had unanswered calls): `(signal, why)`.
    pub wanted: Option<(String, String)>,
    /// A steer from a background review, added to the next tool result (or
    /// sent with the final answer back if the run is about to finish).
    pub steer: Option<String>,
    /// The run dropped its plan: its final answer is reviewed, whatever its status.
    pub plan_dropped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAdvice {
    pub attempt: u32,
    pub blocking: bool,
    pub signal: String,
    /// For a blocking review: the summary the run finishes with if the
    /// supervisor lets the answer stand.
    #[serde(default)]
    pub summary: String,
}

impl AdviceState {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

pub(super) fn is_default_advice(state: &AdviceState) -> bool {
    state.is_default()
}
