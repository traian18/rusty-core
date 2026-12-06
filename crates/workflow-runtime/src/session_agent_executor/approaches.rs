//! The approach guides of a step's session: the parent session's catalog,
//! fixed for the attempt, and the guides the step names, which its first
//! message carries (C14). A named id the catalog does not have is reported
//! by the step's agent and skipped; the step still runs (C15).

use std::sync::Arc;

use async_trait::async_trait;
use rusty_protocol::approaches::{ApproachGuide, StepGuides};
use rusty_runtime::session_runtime::{ApproachRefresh, ApproachRefresher, SessionRuntime};

use super::IsolatedSessionAgentExecutor;
use crate::orchestration::AgentStepRequest;

/// The catalog a step attempt works with and the guides it names.
pub(super) struct StepApproaches {
    refresh: ApproachRefresh,
    /// The named guides the catalog has, in the step's order.
    pub guides: Vec<ApproachGuide>,
}

/// Hands the step's session the catalog the prompt was built from.
struct FixedApproaches(ApproachRefresh);

#[async_trait]
impl ApproachRefresher for FixedApproaches {
    async fn refresh(&self) -> ApproachRefresh {
        self.0.clone()
    }
}

impl StepApproaches {
    pub fn install(self, session: &SessionRuntime) {
        session.set_approach_refresher(Arc::new(FixedApproaches(self.refresh)));
    }
}

impl IsolatedSessionAgentExecutor {
    /// The parent's guides for this attempt, or none when the parent has
    /// none and the step names none.
    pub(super) async fn step_approaches(
        &self,
        request: &AgentStepRequest,
    ) -> Option<StepApproaches> {
        let mut refresh = match self.parent.approach_refresher() {
            Some(refresher) => refresher.refresh().await,
            None if request.approaches.is_empty() => return None,
            // Still announce the named ids as unknown.
            None => ApproachRefresh::default(),
        };
        let guides = request
            .approaches
            .iter()
            .filter_map(|id| refresh.index.get(id).cloned())
            .collect();
        if !request.approaches.is_empty() {
            refresh.step = Some(StepGuides {
                step: request.node_id.as_str().to_owned(),
                ids: request.approaches.clone(),
            });
        }
        Some(StepApproaches { refresh, guides })
    }
}
