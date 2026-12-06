//! What the tools answer after any change: where the program is, where it
//! stopped, what it printed, and the step that usually comes next.

use serde_json::{json, Value};

use crate::session::state::RunState;
use crate::session::{DebugSession, Verified};

/// Output lines returned per answer, at most.
pub const MAX_LINES: usize = 200;
/// Characters kept per output line.
const MAX_LINE_CHARS: usize = 500;

/// The session's state, new output and, when stopped, the innermost frames.
pub async fn report(session: &mut DebugSession, points: Vec<Verified>) -> Value {
    let run = session.state.run_state();
    let mut answer = json!({
        "adapter": session.kind.as_str(),
        "target": session.target,
        "state": run,
    });
    if run.is_stopped() {
        if let Ok(frames) = session.stack(5).await {
            answer["frames"] = json!(frames);
        }
    }
    if !points.is_empty() {
        let unverified = points.iter().any(|p| !p.verified);
        answer["points"] = json!(points);
        if unverified {
            answer["points_note"] = json!(
                "Unverified points will not fire yet: the line may have no code, the file may not \
                 be part of the build, or the code is not loaded yet (it may verify once loaded)."
            );
        }
    }
    let output = session.state.take_output(MAX_LINES, None);
    if !output.lines.is_empty() || output.more > 0 || output.dropped > 0 {
        answer["output"] = output_json(output);
    }
    answer["next"] = json!(next_step(&run));
    answer
}

pub fn output_json(output: crate::session::state::NewOutput) -> Value {
    let lines: Vec<String> = output
        .lines
        .iter()
        .map(|line| {
            let text = cut(&line.text, MAX_LINE_CHARS);
            match line.category.as_str() {
                "stdout" | "console" => text,
                other => format!("[{other}] {text}"),
            }
        })
        .collect();
    let mut value = json!({ "lines": lines });
    if output.more > 0 {
        value["more"] = json!(output.more);
    }
    if output.dropped > 0 {
        value["dropped"] = json!(output.dropped);
    }
    value
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}…")
}

fn next_step(run: &RunState) -> &'static str {
    match run {
        RunState::Starting | RunState::Running => {
            "Running. Drive the behaviour (a request, an input) and op wait, or op pause."
        }
        RunState::Stopped { .. } => {
            "Stopped. Look with stack, variables and evaluate, then continue or step. Record what \
             you saw as evidence (evidence_kind debugger) if an investigation is open."
        }
        RunState::Exited { .. } | RunState::Terminated => {
            "Ended. Record what the output shows as evidence (evidence_kind trace) if an \
             investigation is open; debug_start runs it again."
        }
    }
}
