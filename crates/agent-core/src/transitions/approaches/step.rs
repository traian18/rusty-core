//! Guides a workflow step names (C14): the step's first message already
//! carries them, so the run records them as delivered (trigger `step`,
//! outside the host budget) and no trigger or load sends them again. An id
//! the run's index does not have is reported and skipped (C15).

use rusty_protocol::approaches::{DeliveryTrigger, StepGuides, WithheldReason};
use rusty_protocol::effects::AgentEffect;
use rusty_protocol::events::AgentEvent;

use super::deliver::{delivered_event, estimate_tokens};
use crate::agent::Agent;

impl Agent {
    pub(super) fn seed_step_guides(&mut self, step: &StepGuides, effects: &mut Vec<AgentEffect>) {
        for id in &step.ids {
            if self.state.behavior.run.approaches.is_delivered(id) {
                continue;
            }
            let Some(guide) = self.state.approaches.index.get(id).cloned() else {
                effects.push(AgentEffect::Emit {
                    event: AgentEvent::ApproachGuideWithheld {
                        id: id.clone(),
                        trigger: DeliveryTrigger::Step,
                        reason: WithheldReason::UnknownId,
                    },
                });
                continue;
            };
            let text = guide.step_text();
            let tokens = estimate_tokens(&text);
            self.record_delivery(&guide, DeliveryTrigger::Step, &step.step, tokens);
            // Step guides are the step's own instructions, not the host's
            // pick: they do not use up the run's guide budget.
            let ledger = &mut self.state.behavior.run.approaches;
            ledger.tokens_used = ledger.tokens_used.saturating_sub(tokens);
            effects.push(delivered_event(
                &guide,
                DeliveryTrigger::Step,
                &step.step,
                tokens,
                false,
                &text,
            ));
        }
    }
}
