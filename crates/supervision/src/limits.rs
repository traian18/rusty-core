//! When the monitor notes a signal, asks for advice, and stops a run.

/// The values at which one signal is noted to the model, sent to the
/// supervisor for advice, and stops the run. [`Threshold::NEVER`] turns a
/// level off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Threshold {
    pub note: u64,
    pub advise: u64,
    pub stop: u64,
}

impl Threshold {
    pub const OFF: Self = Self {
        note: Self::NEVER,
        advise: Self::NEVER,
        stop: Self::NEVER,
    };
    pub const NEVER: u64 = u64::MAX;

    /// Noted, then sent for advice; never stopped (chat and goal runs).
    pub const fn advise(note: u64, advise: u64) -> Self {
        Self {
            note,
            advise,
            stop: Self::NEVER,
        }
    }

    /// Noted, then stopped (a workflow's build attempt).
    pub const fn stop(note: u64, stop: u64) -> Self {
        Self {
            note,
            advise: Self::NEVER,
            stop,
        }
    }
}

/// Per signal, when the monitor speaks up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    pub tool_calls: Threshold,
    pub edits_of_one_file: Threshold,
    pub reads_of_one_file: Threshold,
    pub failed_edits: Threshold,
    /// Failed project checks in a row with no fewer errors than the best so far.
    pub checks_without_progress: Threshold,
    /// Failures of one check since it last passed. Guide only: its note
    /// level triggers approach guides and nothing else.
    pub same_check_failed: Threshold,
    /// Failed tool calls in a row, of any tool.
    pub error_streak: Threshold,
    /// Identical calls (same tool, same arguments) in a row.
    pub repeated_call: Threshold,
    /// Thousands of input tokens sent to the model since the last edit that applied.
    pub tokens_since_edit_k: Threshold,
    /// Whether a dropped plan and a final answer that is not done are
    /// reported (always at the advise level, with no note to the model).
    pub decision_points: bool,
    /// A planning step: its notes ask for the plan instead of the change.
    pub planner: bool,
}

impl Limits {
    /// A chat or goal run: notes at the levels healthy runs rarely reach,
    /// advice at the levels the Phase 0 replay found in failing runs and
    /// almost never in healthy ones; never stopped by the monitor.
    pub fn run() -> Self {
        Self {
            tool_calls: Threshold::advise(160, 220),
            edits_of_one_file: Threshold::advise(25, 60),
            reads_of_one_file: Threshold::advise(12, 25),
            failed_edits: Threshold::advise(6, 12),
            checks_without_progress: Threshold::advise(3, 6),
            same_check_failed: Threshold::advise(2, Threshold::NEVER),
            error_streak: Threshold::advise(Threshold::NEVER, 4),
            repeated_call: Threshold::advise(Threshold::NEVER, 3),
            tokens_since_edit_k: Threshold::advise(1_000, 2_000),
            decision_points: true,
            planner: false,
        }
    }

    /// A workflow's build attempt (the watchdog's limits, set between the
    /// healthy and stuck build steps of the 2026-10-25 traces): notes, then
    /// a stop so the task queue can undo the attempt and split the task.
    pub fn attempt() -> Self {
        Self {
            tool_calls: Threshold::stop(160, 220),
            edits_of_one_file: Threshold::stop(25, 60),
            reads_of_one_file: Threshold::stop(12, 25),
            failed_edits: Threshold::stop(6, 12),
            checks_without_progress: Threshold::stop(3, 6),
            same_check_failed: Threshold::stop(2, Threshold::NEVER),
            error_streak: Threshold::OFF,
            repeated_call: Threshold::OFF,
            tokens_since_edit_k: Threshold::OFF,
            decision_points: false,
            planner: false,
        }
    }

    /// A task planner: a note to write the plan after 40 calls (the healthy
    /// planners of the 2026-10-25 traces made 10-36) or the fourth read of
    /// one file; never stopped, as a stopped planner has no plan.
    pub fn planner() -> Self {
        Self {
            tool_calls: Threshold::stop(40, Threshold::NEVER),
            reads_of_one_file: Threshold::stop(4, Threshold::NEVER),
            edits_of_one_file: Threshold::OFF,
            failed_edits: Threshold::OFF,
            checks_without_progress: Threshold::OFF,
            same_check_failed: Threshold::OFF,
            planner: true,
            ..Self::attempt()
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::run()
    }
}
