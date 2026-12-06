//! How a run that received guides ended: one `ApproachGuideOutcome` per
//! delivery when the run settles (C31), with the failed checks and signals
//! counted after each delivery.

use rusty_protocol::approaches::RunOutcomeKind;
use rusty_protocol::effects::AgentEffect;
use rusty_protocol::events::AgentEvent;
use rusty_supervision::SignalKind;

use crate::agent::Agent;

impl Agent {
    /// Notes the signals that make a run count as stalled: a repeated bad
    /// attempt at any point, or a final answer that is not done (until a
    /// later answer is).
    pub(in crate::transitions) fn note_stall_signals(
        &mut self,
        kinds: &[String],
        final_answer: bool,
    ) {
        let ledger = &mut self.state.behavior.run.approaches;
        let has = |kind: SignalKind| kinds.iter().any(|name| name == kind.as_str());
        if has(SignalKind::RepeatedBadAttempt) {
            ledger.stalled_by = Some(SignalKind::RepeatedBadAttempt.as_str().to_owned());
        } else if final_answer {
            let not_done = has(SignalKind::FinalNotDone);
            let bad_attempt =
                ledger.stalled_by.as_deref() == Some(SignalKind::RepeatedBadAttempt.as_str());
            if !bad_attempt {
                ledger.stalled_by = not_done.then(|| SignalKind::FinalNotDone.as_str().to_owned());
            }
        }
    }

    /// The outcome events of the active run's deliveries; none when no run
    /// is active (a run rejected before it started).
    pub(in crate::transitions) fn approach_outcomes(&self, succeeded: bool) -> Vec<AgentEffect> {
        if self.state.active_run.is_none() {
            return Vec::new();
        }
        let ledger = &self.state.behavior.run.approaches;
        let outcome = match (&ledger.stalled_by, succeeded) {
            (Some(_), _) => RunOutcomeKind::Stalled,
            (None, true) => RunOutcomeKind::Passed,
            (None, false) => RunOutcomeKind::Failed,
        };
        let model = self
            .state
            .behavior
            .profile
            .execution_params(&self.state.execution_params)
            .model;
        ledger
            .delivered
            .iter()
            .map(|guide| AgentEffect::Emit {
                event: AgentEvent::ApproachGuideOutcome {
                    id: guide.id.clone(),
                    version: guide.version,
                    hash: guide.hash.clone(),
                    trigger: guide.trigger,
                    model: model.clone(),
                    outcome,
                    failed_checks_after: ledger
                        .failed_checks
                        .saturating_sub(guide.checks_failed_at),
                    signals_after: ledger.signals.saturating_sub(guide.signals_at),
                },
            })
            .collect()
    }
}
