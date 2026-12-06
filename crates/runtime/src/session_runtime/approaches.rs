//! The approach guide catalog for each run: before a prompt starts a run,
//! the host's refresher may rebuild it (when guide files changed), and the
//! root agent gets it ahead of `StartRun`.

use std::sync::Arc;

use async_trait::async_trait;
use rusty_protocol::approaches::{ApproachIndex, CatalogProblem, StepGuides};
use rusty_protocol::commands::AgentCommand;

use super::SessionRuntime;
use crate::locks::MutexExt;

/// A run's guides, the guide files that could not be read, and (for a
/// workflow step) the guides its first message carries.
#[derive(Debug, Clone, Default)]
pub struct ApproachRefresh {
    pub index: ApproachIndex,
    pub problems: Vec<CatalogProblem>,
    pub step: Option<StepGuides>,
}

/// Builds the guide catalog for the next run. Implementations rediscover
/// only when guide files changed and keep the previous catalog on errors.
#[async_trait]
pub trait ApproachRefresher: Send + Sync {
    async fn refresh(&self) -> ApproachRefresh;
}

impl SessionRuntime {
    /// Install the refresher asked before each prompt. Without one, agents
    /// have no guides.
    pub fn set_approach_refresher(&self, refresher: Arc<dyn ApproachRefresher>) {
        *self.approaches.lock_or_recover() = Some(refresher);
    }

    /// The installed refresher, so sessions this one delegates to (workflow
    /// steps) can work with the same guides.
    pub fn approach_refresher(&self) -> Option<Arc<dyn ApproachRefresher>> {
        self.approaches.lock_or_recover().clone()
    }

    /// The catalog command for the next run, when a refresher is installed.
    pub(super) async fn approaches_command(&self) -> Option<AgentCommand> {
        let refresher = self.approaches.lock_or_recover().clone()?;
        let ApproachRefresh {
            index,
            problems,
            step,
        } = refresher.refresh().await;
        Some(AgentCommand::SetApproaches {
            index,
            problems,
            step,
        })
    }
}
