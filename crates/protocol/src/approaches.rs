//! Approach guides: short, editable texts that tell an agent how to approach
//! one kind of problem (debugging a failing check, an architecture decision,
//! splitting a long function, ...).
//!
//! A guide is a skill of kind `approach` (`rusty-skills` discovers it). This
//! module holds the plain data a run works from: the per-run
//! [`ApproachIndex`] of in-scope guides, the [`ApproachSettings`] that bound
//! delivery, and the labels the delivery events carry. No I/O here: the
//! skills crate builds the index, and the agent core decides deliveries from
//! it.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A declared moment that delivers a guide, written `signal:<kind>`,
/// `guideline:<rule id>` or `task:<phrase>` in a guide's front matter.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum ApproachTrigger {
    /// A run monitor signal, by its `SignalKind::as_str` name.
    Signal(String),
    /// A guideline rule violated again in the same file after a fix attempt.
    Guideline(String),
    /// A phrase in the request that starts a run ("add tests", "slow"),
    /// matched whole-word and case-insensitively.
    Task(String),
}

/// Why a trigger string did not parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "invalid approach trigger `{0}`: expected `signal:<kind>`, `guideline:<rule>` or `task:<phrase>`"
)]
pub struct InvalidTrigger(pub String);

impl FromStr for ApproachTrigger {
    type Err = InvalidTrigger;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidTrigger(text.to_string());
        let (kind, name) = text.trim().split_once(':').ok_or_else(invalid)?;
        let name = name.trim();
        if name.is_empty() {
            return Err(invalid());
        }
        match kind.trim() {
            "signal" => Ok(Self::Signal(name.to_string())),
            "guideline" => Ok(Self::Guideline(name.to_string())),
            "task" => Ok(Self::Task(name.to_lowercase())),
            _ => Err(invalid()),
        }
    }
}

impl fmt::Display for ApproachTrigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Signal(name) => write!(f, "signal:{name}"),
            Self::Guideline(rule) => write!(f, "guideline:{rule}"),
            Self::Task(phrase) => write!(f, "task:{phrase}"),
        }
    }
}

impl TryFrom<String> for ApproachTrigger {
    type Error = InvalidTrigger;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        text.parse()
    }
}

impl From<ApproachTrigger> for String {
    fn from(trigger: ApproachTrigger) -> Self {
        trigger.to_string()
    }
}

/// Where a guide came from. Higher sources override lower ones by id, in
/// this order: bundled, user, workspace, repository (explicit roots sit
/// between workspace and repository, as the embedder lists them).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApproachSource {
    Bundled,
    User,
    Workspace,
    Explicit,
    Repository,
}

/// One guide in a run's index: what the catalog lists and what a delivery
/// sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproachGuide {
    /// Lowercase id, equal to the guide's folder name.
    pub id: String,
    pub version: u32,
    pub title: String,
    /// The "use when" line the catalog shows.
    pub use_when: String,
    #[serde(default)]
    pub triggers: Vec<ApproachTrigger>,
    /// Languages it applies to; empty means any.
    #[serde(default)]
    pub languages: Vec<String>,
    /// File globs it applies to; empty means any.
    #[serde(default)]
    pub paths: Vec<String>,
    /// Higher wins when several guides match one moment.
    pub priority: i32,
    pub source: ApproachSource,
    /// The guide text a delivery sends.
    pub body: String,
    /// Approximate size of `body` in tokens.
    pub tokens: u32,
    /// Hash of `body`, so outcomes can tell edits apart within a version.
    pub hash: String,
}

/// Bounds on delivery, set by the host. The defaults are the ones the spec
/// names: host delivery on, 3 host deliveries or 3,000 tokens per agent per
/// run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproachSettings {
    /// Deliver guides on triggers (workflow steps, monitor signals,
    /// repeated guideline violations). Off leaves the catalog and the
    /// approach tools working.
    #[serde(default = "default_true")]
    pub host_delivery: bool,
    #[serde(default = "default_max_host_deliveries")]
    pub max_host_deliveries: u32,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    /// The host provides `approach_find` itself (a helper model), so the
    /// engine does not register the built-in one.
    #[serde(default)]
    pub host_find: bool,
}

impl Default for ApproachSettings {
    fn default() -> Self {
        Self {
            host_delivery: true,
            max_host_deliveries: default_max_host_deliveries(),
            max_tokens: default_max_tokens(),
            host_find: false,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_max_host_deliveries() -> u32 {
    3
}

fn default_max_tokens() -> u32 {
    3_000
}

/// The in-scope guides of one run, fixed when the run starts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproachIndex {
    pub guides: Vec<ApproachGuide>,
    #[serde(default)]
    pub settings: ApproachSettings,
}

impl ApproachIndex {
    pub fn get(&self, id: &str) -> Option<&ApproachGuide> {
        self.guides.iter().find(|guide| guide.id == id)
    }

    pub fn is_empty(&self) -> bool {
        self.guides.is_empty()
    }
}

/// How a guide reached the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryTrigger {
    /// A workflow step named it.
    Step,
    /// A run monitor signal matched one of its triggers.
    Signal,
    /// A guideline rule was violated again in the same file.
    Guideline,
    /// The request that started the run matched one of its task phrases.
    Task,
    /// The model loaded it.
    Model,
    /// A helper model chose (and possibly condensed) it.
    Helper,
}

/// Why a matching guide was not delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WithheldReason {
    /// The agent's guide budget for the run is used up.
    Budget,
    /// It was already delivered in this run.
    AlreadyDelivered,
    /// The work does not match its languages or paths.
    OutOfScope,
    /// No guide has that id.
    UnknownId,
}

/// How a run that received a guide ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcomeKind {
    Passed,
    Failed,
    /// Ended at a monitor stop, a final answer that was not done, or a
    /// workflow task that ended unfinished again.
    Stalled,
}

/// The guides a workflow step names: they go in the step's first message
/// and count as delivered (trigger `step`) in its run, outside the host
/// budget.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepGuides {
    /// The step's node id, reported as the delivery's detail.
    pub step: String,
    /// Guide ids, in the order the step lists them.
    pub ids: Vec<String>,
}

impl ApproachGuide {
    /// How a step's first message carries this guide.
    pub fn step_text(&self) -> String {
        format!(
            "[approach guide: {} v{}, for this step]\n{}",
            self.id,
            self.version,
            self.body.trim_end()
        )
    }
}

/// A guide file that could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogProblem {
    pub path: String,
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triggers_parse_and_print() {
        let signal: ApproachTrigger = "signal:checks_without_progress".parse().unwrap();
        assert_eq!(
            signal,
            ApproachTrigger::Signal("checks_without_progress".into())
        );
        assert_eq!(signal.to_string(), "signal:checks_without_progress");
        let rule: ApproachTrigger = " guideline: limits ".parse().unwrap();
        assert_eq!(rule, ApproachTrigger::Guideline("limits".into()));
        let task: ApproachTrigger = "task: Add Tests".parse().unwrap();
        assert_eq!(task, ApproachTrigger::Task("add tests".into()));
        assert_eq!(task.to_string(), "task:add tests");
    }

    #[test]
    fn bad_triggers_are_rejected() {
        for text in ["", "signal", "signal:", "step:plan", "limits"] {
            assert!(text.parse::<ApproachTrigger>().is_err(), "{text}");
        }
    }

    #[test]
    fn triggers_serialize_as_strings() {
        let json = serde_json::to_string(&ApproachTrigger::Guideline("limits".into())).unwrap();
        assert_eq!(json, "\"guideline:limits\"");
        let back: ApproachTrigger = serde_json::from_str("\"signal:error_streak\"").unwrap();
        assert_eq!(back, ApproachTrigger::Signal("error_streak".into()));
        assert!(serde_json::from_str::<ApproachTrigger>("\"bogus\"").is_err());
    }

    #[test]
    fn settings_default_from_empty_json() {
        let settings: ApproachSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings, ApproachSettings::default());
        assert!(settings.host_delivery);
        assert_eq!(settings.max_host_deliveries, 3);
        assert_eq!(settings.max_tokens, 3_000);
        assert!(!settings.host_find);
    }

    #[test]
    fn labels_are_snake_case() {
        assert_eq!(
            serde_json::to_string(&WithheldReason::AlreadyDelivered).unwrap(),
            "\"already_delivered\""
        );
        assert_eq!(
            serde_json::to_string(&ApproachSource::Repository).unwrap(),
            "\"repository\""
        );
        assert_eq!(
            serde_json::to_string(&RunOutcomeKind::Stalled).unwrap(),
            "\"stalled\""
        );
    }
}
