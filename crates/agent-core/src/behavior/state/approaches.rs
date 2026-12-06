//! The approach guide ledger of one run: what was delivered, what the host
//! budget has left, and the counts outcomes are measured against. Durable,
//! so a restored or compacted run still knows what it received (C23).

use std::collections::BTreeMap;

use rusty_protocol::approaches::DeliveryTrigger;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ApproachLedger {
    /// Guides delivered in this run, in order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub delivered: Vec<DeliveredGuide>,
    /// Tokens of every delivery in this run, model loads included.
    pub tokens_used: u32,
    /// Deliveries that count toward the host budget (all but step guides).
    pub host_deliveries: u32,
    /// Guideline violations seen per `rule path` pair.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub guideline_seen: BTreeMap<String, u32>,
    /// Checks (builds, tests) that failed in this run so far.
    pub failed_checks: u32,
    /// Monitor signals raised in this run so far.
    pub signals: u32,
    /// Why the run looks stalled so far: `repeated_bad_attempt` (kept), or
    /// `final_not_done` while the latest final answer was not done.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stalled_by: Option<String>,
    /// Guides withheld for the budget, each noted to the model once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub withheld: Vec<String>,
}

/// One delivery, with the run's counts when it happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveredGuide {
    pub id: String,
    pub version: u32,
    /// Body hash; empty for a guide the index does not know (a model load
    /// of a guide outside this run's index).
    #[serde(default)]
    pub hash: String,
    pub trigger: DeliveryTrigger,
    #[serde(default)]
    pub detail: String,
    pub tokens: u32,
    /// The model request count of the run when it was delivered.
    pub turn: u32,
    pub checks_failed_at: u32,
    pub signals_at: u32,
}

impl ApproachLedger {
    pub fn is_delivered(&self, id: &str) -> bool {
        self.delivered.iter().any(|guide| guide.id == id)
    }

    pub fn delivered_version(&self, id: &str) -> Option<u32> {
        self.delivered
            .iter()
            .find(|guide| guide.id == id)
            .map(|guide| guide.version)
    }

    /// Records one more violation of `rule` in `path`; returns the count.
    pub fn note_violation(&mut self, rule: &str, path: &str) -> u32 {
        let seen = self
            .guideline_seen
            .entry(format!("{rule} {path}"))
            .or_default();
        *seen += 1;
        *seen
    }
}

pub(super) fn is_default_ledger(ledger: &ApproachLedger) -> bool {
    *ledger == ApproachLedger::default()
}
