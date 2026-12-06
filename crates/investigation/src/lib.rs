//! Investigations: the case file behind reverse-engineering and debugging
//! in one agent session.
//!
//! An investigation keeps the question, the hypotheses, the evidence behind
//! each one and the behaviour model written from them, in
//! `.rusty/investigations/<id>/` (`case.json`, `case.md`, `evidence/`). It
//! lives outside the conversation, so it survives compaction, and subagents
//! write to the same case as the agent that spawned them.
//!
//! The rules ([`rules`]) are what make it more than notes: a hypothesis is
//! confirmed only with linked evidence, a claim about behaviour only with
//! evidence from the target running (or marked static only, with the
//! reason), and an investigation is concluded only when every hypothesis is
//! settled. The `gate` op is for a profile's completion gate: it fails while
//! the session's investigation is open, so the run ends concluded or paused.

pub mod input;
pub mod model;
pub mod ops;
pub mod render;
pub mod rules;
pub mod store;
mod tool;

pub use model::Investigation;
pub use store::Store;
pub use tool::{InvestigationTool, INVESTIGATION_TOOL};
