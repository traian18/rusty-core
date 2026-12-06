//! The `investigation` tool's arguments: one flat object, `op` says which
//! fields matter. Flat rather than a tagged union so every provider's schema
//! handling accepts it.

use schemars::JsonSchema;
use serde::Deserialize;

use crate::model::{ClaimKind, EvidenceKind, HypothesisStatus, Phase, Stance, TargetKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    /// Start an investigation (title, question, target_kind, target, answer_criteria).
    Start,
    /// Re-open an investigation by `id`, or resume the paused one.
    Open,
    /// The investigations in this workspace, most recent first.
    List,
    /// The board: hypotheses, evidence counts, model sections, next step.
    Status,
    /// Move to `phase` (with an optional `note`).
    Phase,
    /// Add a hypothesis (statement, kind), or update one by `id` (status, note, static_only).
    Hypothesis,
    /// Record evidence (evidence_kind, summary, location, source, detail, hypotheses, stance, by).
    Evidence,
    /// Write or replace a behaviour model `section` with `body` (empty body removes it).
    Model,
    /// Finish with a `summary`, once every hypothesis is settled.
    Conclude,
    /// Wait for the user, with the `reason`.
    Pause,
    /// Used by the completion gate: fails while an investigation is open.
    Gate,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct Input {
    pub op: Op,
    /// start: a short name for the investigation.
    #[serde(default)]
    pub title: Option<String>,
    /// start: what has to be found out, in one or two sentences.
    #[serde(default)]
    pub question: Option<String>,
    /// start: source | binary | service | mixed.
    #[serde(default)]
    pub target_kind: Option<TargetKind>,
    /// start: the app, binary, service or command line under investigation.
    #[serde(default)]
    pub target: Option<String>,
    /// start: what counts as an answer.
    #[serde(default)]
    pub answer_criteria: Option<String>,
    /// open: the investigation id. hypothesis: the hypothesis id (H1, ...) to update.
    #[serde(default)]
    pub id: Option<String>,
    /// phase: frame | map | hypothesize | trace | refute | model.
    #[serde(default)]
    pub phase: Option<Phase>,
    /// hypothesis: the claim, one sentence a test could prove wrong.
    #[serde(default)]
    pub statement: Option<String>,
    /// hypothesis: structure (how it is built) or behaviour (what it does when it runs).
    #[serde(default)]
    pub kind: Option<ClaimKind>,
    /// hypothesis: open | confirmed | refuted | dropped.
    #[serde(default)]
    pub status: Option<HypothesisStatus>,
    /// hypothesis: confirmed without runtime evidence because the target cannot run here (say why in note).
    #[serde(default)]
    pub static_only: Option<bool>,
    /// phase, hypothesis: a remark (why dropped, why static only, ...).
    #[serde(default)]
    pub note: Option<String>,
    /// evidence: code | binary | doc | command | trace | debugger | capture | observation.
    #[serde(default)]
    pub evidence_kind: Option<EvidenceKind>,
    /// evidence: what was seen, in a sentence or two.
    #[serde(default)]
    pub summary: Option<String>,
    /// evidence: path:line, binary@0xADDR, URL or endpoint.
    #[serde(default)]
    pub location: Option<String>,
    /// evidence: the command, tool call or breakpoint that produced it.
    #[serde(default)]
    pub source: Option<String>,
    /// evidence: the full output worth keeping (saved to a file, not returned).
    #[serde(default)]
    pub detail: Option<String>,
    /// evidence: the hypothesis ids it bears on.
    #[serde(default)]
    pub hypotheses: Option<Vec<String>>,
    /// evidence: supports | refutes | context. Defaults to supports when hypotheses are named.
    #[serde(default)]
    pub stance: Option<Stance>,
    /// evidence: who recorded it (lead, or the subagent's role).
    #[serde(default)]
    pub by: Option<String>,
    /// model: the section title (e.g. "Login flow", "Message format").
    #[serde(default)]
    pub section: Option<String>,
    /// model: the section text; mermaid diagrams welcome.
    #[serde(default)]
    pub body: Option<String>,
    /// pause: what is needed from the user.
    #[serde(default)]
    pub reason: Option<String>,
}

/// `value` trimmed, or `None` when absent or blank.
pub fn text(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}
