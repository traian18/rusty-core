//! The supervisor's view of the queue: a task whose builds keep ending
//! unfinished is a decision point (`rusty-supervision`), reported to the host
//! as a `SupervisionSignal` agent event of this step.

use rusty_protocol::events::{AgentEvent, AgentEventEnvelope, EventVisibility};
use rusty_protocol::ids::{AgentId, EventId, SessionId, Timestamp};
use rusty_supervision::repeated_bad_attempt;

use super::model::{Progress, Task};
use super::queue::Queue;
use crate::orchestration::StepSignal;

/// How much of an unfinished build's reason the signal carries.
const REASON_CHARS: usize = 400;

impl Queue<'_> {
    /// Counts an unfinished build of `task` and, from the second one on,
    /// reports the decision point.
    pub(super) fn note_unfinished_build(&mut self, task: &Task, reason: &str) {
        if let Some(envelope) = unfinished_build(&mut self.progress, task.id.as_str(), reason) {
            self.context.signal(StepSignal::Agent(Box::new(envelope)));
        }
    }

    /// An accepted task starts over: its unfinished builds are history.
    pub(super) fn forget_unfinished_builds(&mut self, task: &Task) {
        self.progress.unfinished_builds.remove(task.id.as_str());
    }
}

/// Counts the build in `progress` (so a resumed run keeps the count) and
/// returns the event to report, if this build makes it a decision point.
fn unfinished_build(
    progress: &mut Progress,
    task_id: &str,
    reason: &str,
) -> Option<AgentEventEnvelope> {
    let count = progress
        .unfinished_builds
        .entry(task_id.to_owned())
        .or_default();
    *count += 1;
    let reason: String = reason.chars().take(REASON_CHARS).collect();
    let signal = repeated_bad_attempt(task_id, *count, &reason)?;
    Some(AgentEventEnvelope {
        event_id: EventId::new(),
        session_id: SessionId::new(),
        agent_id: AgentId::new(),
        parent_agent_id: None,
        run_id: None,
        agent_sequence: 0,
        session_sequence: None,
        timestamp: Timestamp::now(),
        visibility: EventVisibility::User,
        event: AgentEvent::SupervisionSignal {
            signal: signal.kind.as_str().to_owned(),
            key: signal.key,
            value: signal.value,
            level: signal.level.as_str().to_owned(),
            message: signal.message,
            decision_point: true,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(envelope: Option<AgentEventEnvelope>) -> Option<(String, u64, String)> {
        match envelope?.event {
            AgentEvent::SupervisionSignal {
                key,
                value,
                message,
                ..
            } => Some((key, value, message)),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn the_second_unfinished_build_of_a_task_is_reported_and_counts_survive_a_resume() {
        let mut progress = Progress::default();
        assert!(unfinished_build(&mut progress, "T4", "status checkpoint: too large").is_none());
        assert!(unfinished_build(&mut progress, "T5", "stopped: 220 calls").is_none());
        let saved = serde_json::to_value(&progress).unwrap();
        let mut resumed: Progress = serde_json::from_value(saved).unwrap();
        let (key, value, message) =
            signal(unfinished_build(&mut resumed, "T4", &"x".repeat(1_000))).unwrap();
        assert_eq!((key.as_str(), value), ("task:T4", 2));
        assert!(message.len() < 520, "the reason is cut: {}", message.len());
        assert_eq!(
            signal(unfinished_build(&mut resumed, "T4", "again")).map(|s| s.1),
            Some(3)
        );
    }
}
