//! Delivering a guide: the text the model gets, once per run, within the
//! host budget, announced as an event (C20–C22, C28).

use rusty_protocol::approaches::{ApproachGuide, DeliveryTrigger, WithheldReason};
use rusty_protocol::effects::AgentEffect;
use rusty_protocol::events::AgentEvent;
use rusty_protocol::tools::{ToolCall, ToolHint, ToolResult};

use crate::agent::Agent;
use crate::behavior::DeliveredGuide;

/// What a host delivery adds to the next message the model reads.
pub(super) fn host_text(guide: &ApproachGuide, because: &str, also: &[&ApproachGuide]) -> String {
    let mut text = format!(
        "[approach guide: {} v{}, because: {because}]\n{}",
        guide.id,
        guide.version,
        guide.body.trim_end()
    );
    if !also.is_empty() {
        let ids: Vec<&str> = also.iter().map(|guide| guide.id.as_str()).collect();
        text.push_str(&format!(
            "\nAlso matching: {} (approach_load to read it).",
            ids.join(", ")
        ));
    }
    text
}

/// Approximate tokens of `text`, the same estimate the catalog uses.
pub(super) fn estimate_tokens(text: &str) -> u32 {
    u32::try_from(text.len().div_ceil(4)).unwrap_or(u32::MAX)
}

impl Agent {
    /// Delivers the first of `candidates` (best first) that this run has not
    /// received, naming the rest. Returns the text to add to the model's
    /// next message, or a one-line note when the budget withholds it.
    pub(in crate::transitions) fn deliver_by_host(
        &mut self,
        candidates: &[ApproachGuide],
        trigger: DeliveryTrigger,
        detail: &str,
        effects: &mut Vec<AgentEffect>,
    ) -> Option<String> {
        if !self.state.approaches.host_delivery() {
            return None;
        }
        let ledger = &self.state.behavior.run.approaches;
        let fresh: Vec<&ApproachGuide> = candidates
            .iter()
            .filter(|guide| !ledger.is_delivered(&guide.id))
            .collect();
        let (best, also) = fresh.split_first()?;
        let text = host_text(best, detail, also);
        let tokens = estimate_tokens(&text);
        let settings = self.state.approaches.index.settings;
        let over_budget = ledger.host_deliveries >= settings.max_host_deliveries
            || ledger.tokens_used.saturating_add(tokens) > settings.max_tokens;
        if over_budget {
            return self.withhold(&best.id, trigger, effects);
        }
        let guide = (*best).clone();
        self.state.behavior.run.approaches.host_deliveries += 1;
        self.record_delivery(&guide, trigger, detail, tokens);
        effects.push(delivered_event(
            &guide, trigger, detail, tokens, false, &text,
        ));
        Some(text)
    }

    fn withhold(
        &mut self,
        id: &str,
        trigger: DeliveryTrigger,
        effects: &mut Vec<AgentEffect>,
    ) -> Option<String> {
        let ledger = &mut self.state.behavior.run.approaches;
        if ledger.withheld.iter().any(|withheld| withheld == id) {
            return None;
        }
        ledger.withheld.push(id.to_owned());
        effects.push(AgentEffect::Emit {
            event: AgentEvent::ApproachGuideWithheld {
                id: id.to_owned(),
                trigger,
                reason: WithheldReason::Budget,
            },
        });
        Some(format!(
            "[approach guide {id} matches, but this run's guide budget is used; approach_load {id} reads it.]"
        ))
    }

    pub(super) fn record_delivery(
        &mut self,
        guide: &ApproachGuide,
        trigger: DeliveryTrigger,
        detail: &str,
        tokens: u32,
    ) {
        let turn = self.state.behavior.run.turns;
        let ledger = &mut self.state.behavior.run.approaches;
        ledger.tokens_used = ledger.tokens_used.saturating_add(tokens);
        ledger.delivered.push(DeliveredGuide {
            id: guide.id.clone(),
            version: guide.version,
            hash: guide.hash.clone(),
            trigger,
            detail: detail.to_owned(),
            tokens,
            turn,
            checks_failed_at: ledger.failed_checks,
            signals_at: ledger.signals,
        });
    }

    /// A tool result that carried a guide (`approach_load`, `skill_load` of
    /// a guide, the host's helper): always answered, counted (C22).
    pub(in crate::transitions) fn record_loaded_guides(
        &mut self,
        call: &ToolCall,
        result: &ToolResult,
        text: &str,
        effects: &mut Vec<AgentEffect>,
    ) {
        for hint in &result.hints {
            let ToolHint::ApproachDelivered {
                id,
                version,
                condensed,
            } = hint
            else {
                continue;
            };
            let trigger = match call.name.as_str() {
                "approach_load" | "approach.load" | "skill_load" | "skill.load" => {
                    DeliveryTrigger::Model
                }
                _ => DeliveryTrigger::Helper,
            };
            let guide = self.loaded_guide(id, *version);
            let tokens = estimate_tokens(text);
            self.record_delivery(&guide, trigger, "", tokens);
            effects.push(delivered_event(
                &guide, trigger, "", tokens, *condensed, text,
            ));
        }
    }

    /// The index entry for a loaded guide, or a stand-in with what the hint
    /// says when this run's index does not have it.
    fn loaded_guide(&self, id: &str, version: u32) -> ApproachGuide {
        self.state
            .approaches
            .index
            .get(id)
            .cloned()
            .unwrap_or_else(|| ApproachGuide {
                id: id.to_owned(),
                version,
                title: String::new(),
                use_when: String::new(),
                triggers: Vec::new(),
                languages: Vec::new(),
                paths: Vec::new(),
                priority: 0,
                source: rusty_protocol::approaches::ApproachSource::Explicit,
                body: String::new(),
                tokens: 0,
                hash: String::new(),
            })
    }
}

pub(super) fn delivered_event(
    guide: &ApproachGuide,
    trigger: DeliveryTrigger,
    detail: &str,
    tokens: u32,
    condensed: bool,
    text: &str,
) -> AgentEffect {
    AgentEffect::Emit {
        event: AgentEvent::ApproachGuideDelivered {
            id: guide.id.clone(),
            version: guide.version,
            source: guide.source,
            trigger,
            detail: detail.to_owned(),
            tokens,
            condensed,
            text: text.to_owned(),
        },
    }
}
