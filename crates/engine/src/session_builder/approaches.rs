//! The approach guide catalog across runs: before each run the session asks
//! [`CatalogRefresher`] for the guides, which rediscovers the skill folders
//! only when their fingerprint changed (C1) and builds the run's index.

use std::sync::Arc;

use async_trait::async_trait;
use rusty_protocol::approaches::{ApproachSettings, CatalogProblem};
use rusty_runtime::session_runtime::{ApproachRefresh, ApproachRefresher};
use rusty_skills::{
    approach_index, fingerprint, CatalogHandle, SkillCatalog, SkillError, SkillsConfig,
};
use tokio::sync::Mutex;

/// Rediscovers skills when guide files changed and swaps the catalog every
/// tool and the prompt section read from.
pub(super) struct CatalogRefresher {
    config: SkillsConfig,
    settings: ApproachSettings,
    handle: CatalogHandle,
    seen: Mutex<Seen>,
}

/// What the last discovery found.
struct Seen {
    fingerprint: u64,
    problems: Vec<CatalogProblem>,
}

impl CatalogRefresher {
    /// `fingerprint` and `errors` describe the discovery that filled `handle`.
    pub(super) fn new(
        config: SkillsConfig,
        settings: ApproachSettings,
        handle: CatalogHandle,
        fingerprint: u64,
        errors: &[SkillError],
    ) -> Self {
        Self {
            config,
            settings,
            handle,
            seen: Mutex::new(Seen {
                fingerprint,
                problems: errors.iter().map(SkillError::to_problem).collect(),
            }),
        }
    }
}

#[async_trait]
impl ApproachRefresher for CatalogRefresher {
    async fn refresh(&self) -> ApproachRefresh {
        let mut seen = self.seen.lock().await;
        let now = fingerprint(&self.config).await;
        if now != seen.fingerprint {
            let (catalog, errors) = SkillCatalog::discover(&self.config).await;
            seen.problems = errors.iter().map(SkillError::to_problem).collect();
            if errors
                .iter()
                .any(|error| matches!(error, SkillError::Io { .. }))
            {
                // A file that could not be read keeps the previous catalog;
                // the next run tries again.
                tracing::warn!(
                    problems = errors.len(),
                    "approaches: keeping the previous catalog"
                );
            } else {
                tracing::debug!(skills = catalog.len(), "approaches: catalog refreshed");
                self.handle.replace(Arc::new(catalog));
                seen.fingerprint = now;
            }
        }
        ApproachRefresh {
            index: approach_index(&self.handle.current(), self.settings),
            problems: seen.problems.clone(),
            step: None,
        }
    }
}
