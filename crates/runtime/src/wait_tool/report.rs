//! The result a model reads when its wait ends: short, and saying what to do next.

use std::time::Duration;

use serde_json::Value;

use super::check::CheckRun;
use super::run::{Ended, WaitOutcome};
use super::{MAX_CHECK_FAILURES, RUN_BUDGET};

/// The last lines of a check's output a result shows.
const OUTPUT_LINES: usize = 40;
const OUTPUT_CHARS: usize = 4_000;

/// The tool result for `outcome`: its text, and whether it is an error.
pub fn result(outcome: &WaitOutcome) -> (Value, bool) {
    let (text, is_error) = text(outcome);
    (Value::String(text), is_error)
}

fn text(outcome: &WaitOutcome) -> (String, bool) {
    let waited = duration(outcome.waited);
    let limit = duration(outcome.limit);
    let reason = &outcome.reason;
    let mut lines = Vec::new();
    let mut is_error = false;
    match (&outcome.ended, &outcome.command) {
        (Ended::BudgetUsed, _) => {
            is_error = true;
            lines.push(format!(
                "Not waiting: this run has used all of its waiting time ({}). Do not wait again; report where things stand and what is still pending ({reason}).",
                duration(RUN_BUDGET)
            ));
        }
        (Ended::Cancelled, _) => lines.push(format!("The wait was cancelled after {waited}.")),
        (Ended::Woken(event), _) => lines.push(format!(
            "Woken after {waited} of {limit}: {event}. Deal with that first; call agent_wait again afterwards if you still need to wait for {reason}."
        )),
        (Ended::CheckNow, _) => lines.push(format!(
            "Woken after {waited} of {limit}: you were asked to check now. Check on it ({reason})."
        )),
        (Ended::TimeUp, None) => lines.push(format!(
            "Waited {waited} for: {reason}. Check on it now; if it is still not done, call agent_wait again."
        )),
        (Ended::TimeUp, Some(command)) => {
            lines.push(format!(
                "Still waiting after {waited} and {} of `{command}`: {} did not happen within {limit}.",
                checks(outcome.checks),
                outcome.until.as_deref().unwrap_or("the condition"),
            ));
            lines.push(format!(
                "Wait again if it is worth it ({} of this run's waiting time left), or report it as still pending.",
                duration(outcome.budget_left)
            ));
        }
        (Ended::ConditionMet, command) => lines.push(format!(
            "Done waiting after {waited} and {} of `{}`: {}.",
            checks(outcome.checks),
            command.as_deref().unwrap_or("the check"),
            outcome.until.as_deref().unwrap_or("the condition held"),
        )),
        (Ended::CheckRefused(why), command) => {
            is_error = true;
            lines.push(format!(
                "The check `{}` cannot run: {why}. Check on it with your other tools instead, or wait without a check.",
                command.as_deref().unwrap_or("?")
            ));
        }
        (Ended::CheckFailed(why), command) => {
            is_error = true;
            lines.push(format!(
                "The check `{}` failed {MAX_CHECK_FAILURES} times in a row (last: {why}). Look at why before waiting on it again.",
                command.as_deref().unwrap_or("?")
            ));
        }
    }
    if outcome.shortened && !matches!(outcome.ended, Ended::BudgetUsed) {
        lines.push(format!(
            "(The wait was cut to {limit}: that was all the waiting time this run had left.)"
        ));
    }
    if let Some(CheckRun::Ran { output, exit_code }) = &outcome.last {
        let code = exit_code
            .map(|code| format!(", exit code {code}"))
            .unwrap_or_default();
        let shown = tail(output);
        if shown.is_empty() {
            lines.push(format!("The last check printed nothing{code}."));
        } else {
            lines.push(format!("Last check's output{code}:\n{shown}"));
        }
    }
    (lines.join("\n"), is_error)
}

fn checks(count: u32) -> String {
    if count == 1 {
        "1 check".into()
    } else {
        format!("{count} checks")
    }
}

fn tail(output: &str) -> String {
    let lines: Vec<&str> = output.trim_end().lines().collect();
    let kept = lines[lines.len().saturating_sub(OUTPUT_LINES)..].join("\n");
    if kept.len() <= OUTPUT_CHARS {
        return kept;
    }
    let mut start = kept.len() - OUTPUT_CHARS;
    while !kept.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &kept[start..])
}

/// `45s`, `2m 30s`, `1h 5m`.
pub(super) fn duration(value: Duration) -> String {
    let seconds = value.as_secs_f64().round() as u64;
    match (seconds / 3600, (seconds % 3600) / 60, seconds % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, 0) => format!("{m}m"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, 0, _) => format!("{h}h"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}
