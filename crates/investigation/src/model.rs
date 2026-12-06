//! The case file of one investigation: what is asked, the hypotheses, the
//! evidence behind them and the behaviour model written from them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// One investigation, as stored in `case.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Investigation {
    pub id: String,
    pub title: String,
    pub question: String,
    pub target: Target,
    /// What counts as an answer, written while framing.
    #[serde(default)]
    pub answer_criteria: String,
    pub phase: Phase,
    pub status: Status,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub hypotheses: Vec<Hypothesis>,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
    /// The behaviour model, by section (flows, state machines, sequence
    /// diagrams, data formats), in the order they were first written.
    #[serde(default)]
    pub model: Vec<ModelSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<String>,
    /// Phase changes and pauses, oldest first.
    #[serde(default)]
    pub log: Vec<LogEntry>,
}

/// What is being investigated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub kind: TargetKind,
    /// A path, binary, service or command line; free text.
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    /// An application whose source is in the workspace.
    Source,
    /// A compiled binary, library or app bundle, with or without symbols.
    Binary,
    /// A running service or system reached over a network or IPC.
    Service,
    Mixed,
}

/// Where the investigation is in its process. Phases may be revisited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Frame,
    Map,
    Hypothesize,
    Trace,
    Refute,
    Model,
}

impl Phase {
    pub const ALL: [Phase; 6] = [
        Self::Frame,
        Self::Map,
        Self::Hypothesize,
        Self::Trace,
        Self::Refute,
        Self::Model,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::Map => "map",
            Self::Hypothesize => "hypothesize",
            Self::Trace => "trace",
            Self::Refute => "refute",
            Self::Model => "model",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    /// Waiting for the user (an answer, access, a decision).
    Paused,
    Concluded,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Paused => "paused",
            Self::Concluded => "concluded",
        }
    }
}

/// One claim about how the target works.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hypothesis {
    /// `H1`, `H2`, ... in the order they were made.
    pub id: String,
    pub statement: String,
    pub kind: ClaimKind,
    pub status: HypothesisStatus,
    /// Why it was dropped, why it stays static only, or any other remark.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// Confirmed without runtime evidence, with the reason in `note`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub static_only: bool,
    pub updated_at: String,
}

/// What a claim is about: how the code or binary is built, or what it does
/// when it runs. A behaviour claim needs runtime evidence to be confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClaimKind {
    Structure,
    Behaviour,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HypothesisStatus {
    Open,
    Confirmed,
    Refuted,
    Dropped,
}

impl HypothesisStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Confirmed => "confirmed",
            Self::Refuted => "refuted",
            Self::Dropped => "dropped",
        }
    }
}

/// One observation, linked to the hypotheses it bears on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    /// `E1`, `E2`, ...
    pub id: String,
    pub kind: EvidenceKind,
    pub summary: String,
    /// `path:line`, `binary@0xADDR`, a URL or an endpoint.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub location: String,
    /// The command, tool call or breakpoint that produced it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// The full output, saved next to the case file, relative to its folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail_file: Option<String>,
    #[serde(default)]
    pub hypotheses: Vec<String>,
    pub stance: Stance,
    /// Who recorded it: `lead`, or the role a subagent was given.
    pub by: String,
    pub at: String,
}

/// How evidence was obtained. Runtime kinds come from the target running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    /// Reading source code.
    Code,
    /// Static analysis of a binary: headers, symbols, strings, disassembly.
    Binary,
    /// Documentation, specs, comments, commit history.
    Doc,
    /// Output of running the target or a command against it.
    Command,
    /// Logs, logpoint hits, call or syscall traces.
    Trace,
    /// A breakpoint stop: stack, variables, memory.
    Debugger,
    /// Captured traffic, IPC messages, files written.
    Capture,
    /// Behaviour seen directly (UI, the user's report of a run).
    Observation,
}

impl EvidenceKind {
    /// Whether this kind shows the target running, not just how it is built.
    pub fn is_runtime(self) -> bool {
        matches!(
            self,
            Self::Command | Self::Trace | Self::Debugger | Self::Capture | Self::Observation
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Binary => "binary",
            Self::Doc => "doc",
            Self::Command => "command",
            Self::Trace => "trace",
            Self::Debugger => "debugger",
            Self::Capture => "capture",
            Self::Observation => "observation",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stance {
    Supports,
    Refutes,
    /// Background that bears on no claim either way.
    Context,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelSection {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogEntry {
    pub at: String,
    pub text: String,
}

impl Investigation {
    pub fn hypothesis(&self, id: &str) -> Option<&Hypothesis> {
        self.hypotheses
            .iter()
            .find(|h| h.id.eq_ignore_ascii_case(id))
    }

    /// The evidence linked to hypothesis `id` with `stance`.
    pub fn evidence_for<'a>(
        &'a self,
        id: &'a str,
        stance: Stance,
    ) -> impl Iterator<Item = &'a Evidence> + 'a {
        self.evidence.iter().filter(move |e| {
            e.stance == stance && e.hypotheses.iter().any(|h| h.eq_ignore_ascii_case(id))
        })
    }
}
