//! Which guide a moment calls for: monitor signals (C16) and a guideline
//! rule broken again in the same file (C17). Matches are limited to the
//! file's scope when the moment has a file, and only the best one is
//! delivered, naming the others (C18).

use rusty_protocol::approaches::{ApproachGuide, ApproachTrigger, DeliveryTrigger};
use rusty_protocol::effects::AgentEffect;
use rusty_protocol::messages::{ContentBlock, MessageRole};
use rusty_protocol::tools::{ToolHint, ToolResult};

use super::scope::applies_to_file;
use crate::agent::Agent;

impl Agent {
    /// Signals raised by a tool call (plus any held from a model request):
    /// the text to add to its result, when a guide goes.
    pub(in crate::transitions) fn guides_for_signals(
        &mut self,
        mut kinds: Vec<String>,
        file: Option<&str>,
        effects: &mut Vec<AgentEffect>,
    ) -> Option<String> {
        kinds.extend(std::mem::take(&mut self.state.approaches.held_signals));
        self.deliver_for_signals(&kinds, file, effects)
    }

    /// Signals raised by a model request: kept for the next tool result,
    /// since a request has no message to carry a guide.
    pub(in crate::transitions) fn hold_signals(&mut self, kinds: Vec<String>) {
        if self.state.approaches.host_delivery() {
            self.state.approaches.held_signals.extend(kinds);
        }
    }

    /// Signals raised by a proposed final answer: delivered with the
    /// message that sends the answer back, if there is one.
    pub(in crate::transitions) fn hold_final_signals(&mut self, kinds: Vec<String>) {
        if self.state.approaches.host_delivery() {
            self.state.approaches.held_final = kinds;
        }
    }

    /// At the start of a turn: a guide held from a final answer goes with
    /// the message that sent the answer back.
    pub(in crate::transitions) fn deliver_held_final(&mut self, effects: &mut Vec<AgentEffect>) {
        let kinds = std::mem::take(&mut self.state.approaches.held_final);
        if kinds.is_empty() {
            return;
        }
        let Some(text) = self.deliver_for_signals(&kinds, None, effects) else {
            return;
        };
        match self
            .state
            .messages
            .last_mut()
            .filter(|message| message.role == MessageRole::User)
        {
            Some(message) => message.content.push(ContentBlock::Text { text }),
            None => self.state.behavior.run.pending_request.push(text),
        }
    }

    /// Guideline violations a tool result reports: a rule broken a second
    /// time in the same file brings the guide that lists the rule.
    pub(in crate::transitions) fn guides_for_guidelines(
        &mut self,
        result: &ToolResult,
        effects: &mut Vec<AgentEffect>,
    ) -> Option<String> {
        let mut texts = Vec::new();
        for hint in &result.hints {
            let ToolHint::GuidelineViolation { rule, path, .. } = hint else {
                continue;
            };
            let seen = self
                .state
                .behavior
                .run
                .approaches
                .note_violation(rule, path);
            if seen < 2 || !self.state.approaches.host_delivery() {
                continue;
            }
            let candidates = self.matching(
                |trigger| matches!(trigger, ApproachTrigger::Guideline(name) if name == rule),
                Some(path),
            );
            let detail = format!("{rule} in {path}");
            texts.extend(self.deliver_by_host(
                &candidates,
                DeliveryTrigger::Guideline,
                &detail,
                effects,
            ));
        }
        (!texts.is_empty()).then(|| texts.join("\n\n"))
    }

    fn deliver_for_signals(
        &mut self,
        kinds: &[String],
        file: Option<&str>,
        effects: &mut Vec<AgentEffect>,
    ) -> Option<String> {
        if kinds.is_empty() || !self.state.approaches.host_delivery() {
            return None;
        }
        let candidates = self.matching(
            |trigger| matches!(trigger, ApproachTrigger::Signal(kind) if kinds.contains(kind)),
            file,
        );
        let best = candidates
            .iter()
            .find(|guide| !self.state.behavior.run.approaches.is_delivered(&guide.id))?;
        let detail = best
            .triggers
            .iter()
            .find_map(|trigger| match trigger {
                ApproachTrigger::Signal(kind) if kinds.contains(kind) => Some(kind.clone()),
                _ => None,
            })
            .unwrap_or_default();
        self.deliver_by_host(&candidates, DeliveryTrigger::Signal, &detail, effects)
    }

    /// The run's guides with a trigger `wanted` accepts that apply to
    /// `file` (when there is one), highest priority first.
    fn matching(
        &self,
        wanted: impl Fn(&ApproachTrigger) -> bool,
        file: Option<&str>,
    ) -> Vec<ApproachGuide> {
        let mut guides: Vec<ApproachGuide> = self
            .state
            .approaches
            .index
            .guides
            .iter()
            .filter(|guide| guide.triggers.iter().any(&wanted))
            .filter(|guide| file.is_none_or(|file| applies_to_file(guide, file)))
            .cloned()
            .collect();
        guides.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.id.cmp(&b.id)));
        guides
    }
}
