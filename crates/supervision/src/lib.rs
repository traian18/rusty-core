//! The run monitor: notices a run that keeps working without getting
//! anywhere, or that is about to give up, from its tool calls, usage and
//! answers alone. No model is asked; the monitor only counts.
//!
//! Layers:
//! - [`Limits`]: per signal, the value at which the monitor notes it to the
//!   model, asks for advice (the host's supervisor) and stops the run.
//! - [`MonitorState`]: the counters of one run, durable so a restored agent
//!   keeps them, fed by [`MonitorState::on_request`],
//!   [`MonitorState::on_tool_result`] and [`MonitorState::on_final_answer`].
//! - [`Signal`]: what crossed a level, with the note the model is shown.
//!
//! The limits come from replaying 1,631 stored agent sessions (Phase 0 of the
//! supervisor design, 2026-12-01): counters that healthy builds trip as often
//! as failing ones only note; the rare ones (2M tokens read since the last
//! edit, 12 failed edits, 220 calls, 4 errors in a row, 3 identical calls)
//! ask for advice; a dropped plan and a final answer that is not done are
//! decision points, where most failed runs give up, as is a workflow task
//! whose builds end unfinished a second time ([`repeated_bad_attempt`]).

mod attempts;
mod limits;
mod monitor;
mod signal;
mod text;
mod todos;
mod tokens;

pub use attempts::repeated_bad_attempt;
pub use limits::{Limits, Threshold};
pub use monitor::MonitorState;
pub use signal::{Level, Signal, SignalKind};
pub use text::{
    error_count, file_argument, is_check, is_edit, lead_not_done, output_text, preview_text,
};
pub use tokens::prompt_tokens;

#[cfg(test)]
mod tests;
