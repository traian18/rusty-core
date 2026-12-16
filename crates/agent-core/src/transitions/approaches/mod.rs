//! Approach guides: the catalog a run works with, and what reaches the
//! model. The host sends a catalog before each run; it takes effect when the
//! run starts, so a run never sees a guide change half way (C8).

mod deliver;
mod outcome;
mod scope;
mod step;
mod task;
mod triggers;

use std::sync::Arc;

use rusty_protocol::approaches::{ApproachIndex, CatalogProblem, StepGuides};
use rusty_protocol::effects::AgentEffect;
use rusty_protocol::events::AgentEvent;
use rusty_protocol::tools::{ToolCall, ToolResult};
use serde_json::json;

use crate::agent::Agent;

impl Agent {
    /// Keep the host's catalog for the next run start.
    pub(super) fn set_approaches(
        &mut self,
        index: ApproachIndex,
        problems: Vec<CatalogProblem>,
        step: Option<StepGuides>,
    ) -> Vec<AgentEffect> {
        self.state.approaches.pending = Some((Arc::new(index), problems));
        self.state.approaches.pending_step = step;
        Vec::new()
    }

    /// At run start: make a waiting catalog this run's and announce it.
    pub(super) fn start_run_approaches(&mut self) -> Vec<AgentEffect> {
        self.state.approaches.held_signals.clear();
        self.state.approaches.held_final.clear();
        let mut effects = Vec::new();
        if let Some((index, problems)) = self.state.approaches.pending.take() {
            let guides = u32::try_from(index.guides.len()).unwrap_or(u32::MAX);
            self.state.approaches.index = index;
            effects.push(AgentEffect::Emit {
                event: AgentEvent::ApproachCatalogReady { guides, problems },
            });
        }
        if let Some(step) = self.state.approaches.pending_step.take() {
            self.seed_step_guides(&step, &mut effects);
        }
        effects
    }

    /// A load of a guide this run already received gets a short note
    /// instead of the body again (C13); the call does not run.
    pub(super) fn already_delivered(&self, call: &ToolCall) -> Option<ToolResult> {
        let key = match call.name.as_str() {
            // `approach.load` and `skill.load`: the names before 2026-12-15, in saved transcripts.
            "approach_load" | "approach.load" => "id",
            "skill_load" | "skill.load" => "name",
            _ => return None,
        };
        let id = call.arguments.get(key)?.as_str()?;
        let version = self.state.behavior.run.approaches.delivered_version(id)?;
        Some(ToolResult::new(
            call.id,
            json!({
                "status": "already_delivered",
                "id": id,
                "version": version,
                "note": "This guide was already given to you in this run; follow it from there.",
            }),
            false,
        ))
    }
}
