//! Across attempts: a workflow task whose builds keep ending unfinished.

use crate::signal::{Level, Signal, SignalKind};

/// The decision point for a task whose build ended unfinished `attempts`
/// times: none for the first, advice from the second on. In the Phase 0
/// replay, failing tasks were retried up to 9 times with the same shape of
/// give-up; advice before the third attempt would have cut that chain.
pub fn repeated_bad_attempt(task: &str, attempts: u64, reason: &str) -> Option<Signal> {
    (attempts >= 2).then(|| Signal {
        kind: SignalKind::RepeatedBadAttempt,
        key: format!("task:{task}"),
        value: attempts,
        level: Level::Advise,
        message: format!(
            "Task {task} ended without a finished build {attempts} times; the last one: {}",
            reason.trim()
        ),
    })
}
