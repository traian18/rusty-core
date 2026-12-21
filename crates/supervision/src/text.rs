//! Reading tool arguments and results.

use serde_json::Value;

/// The file a call works on: its `path` or `file_path` argument.
pub fn file_argument(arguments: &Value) -> Option<String> {
    ["path", "file_path"]
        .iter()
        .find_map(|key| arguments.get(key).and_then(Value::as_str))
        .map(|path| path.trim_start_matches("./").to_owned())
}

/// The text of a tool result: its strings with their real line breaks (a
/// check's failure comes as `{"error": "..."}`, whose JSON form would escape
/// them).
pub fn output_text(output: &Value) -> String {
    match output {
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(output_text).collect::<Vec<_>>().join("\n"),
        Value::Object(fields) => fields
            .values()
            .map(output_text)
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

/// [`output_text`] of a result that was already serialized (an agent's tool
/// result preview); the preview itself when it is not JSON.
pub fn preview_text(preview: &str) -> String {
    serde_json::from_str::<Value>(preview)
        .map(|value| output_text(&value))
        .unwrap_or_else(|_| preview.to_owned())
}

/// The first "N errors" (or "N error") in a check's output.
pub fn error_count(text: &str) -> Option<u64> {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.windows(2).find_map(|pair| {
        let word = pair[1].trim_end_matches(|c: char| !c.is_alphanumeric());
        (word == "errors" || word == "error")
            .then(|| pair[0].parse().ok())
            .flatten()
    })
}

/// The tools that change a file, read one, and run a project check, under
/// the IDE's names and the core's.
pub fn is_edit(tool: &str) -> bool {
    matches!(tool, "edit_file" | "write_file" | "fs.edit" | "fs.write")
}

pub(crate) fn is_read(tool: &str) -> bool {
    matches!(tool, "read_file" | "fs.read")
}

/// Whether the tool runs a project check (a build, tests, a typecheck).
pub fn is_check(tool: &str) -> bool {
    tool == "run_check"
}

/// Bookkeeping tools: calling them twice in a row is not a loop. Waiting
/// again (`agent_wait`) while a build still runs is not one either.
pub(crate) fn is_bookkeeping(tool: &str) -> bool {
    matches!(
        tool,
        "update_todos" | "report_progress" | "job_output" | "agent_wait"
    )
}

/// What an answer without a status line says about itself in its first
/// sentence: chat answers lead with "**B0 remains incomplete.**" or "Phase 0
/// is not finished" rather than a `Status:` line (the 2026-12-05 exxora run,
/// where the supervisor never saw a not-done answer). The phrases name the
/// work's state, so "Fixed the incomplete validation" does not count.
pub fn lead_not_done(answer: &str) -> bool {
    const NOT_DONE: [&str; 18] = [
        " is not complete",
        " is not finished",
        " is not done",
        " isn't complete",
        " isn't finished",
        " isn't done",
        " is incomplete",
        " is still incomplete",
        " remains incomplete",
        " remain incomplete",
        " is still in progress",
        " remains in progress",
        " is underway",
        " is partially",
        " is blocked",
        " not yet complete",
        " not yet finished",
        " not yet done",
    ];
    let lead: String = answer
        .trim()
        .split("\n\n")
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '#' | '`'))
        .collect::<String>()
        .to_lowercase();
    let first = lead.split(['.', '!', '\n']).next().unwrap_or_default();
    let first = format!(" {}", first.replace('\u{2019}', "'"));
    NOT_DONE.iter().any(|phrase| first.contains(phrase))
}

/// Whether a final answer's status (see the behavior layer's
/// `FinalStatus`: lower-cased, cut at the first separator) says the work is
/// not done.
pub(crate) fn status_not_done(status: &str) -> bool {
    const NOT_DONE: [&str; 9] = [
        "checkpoint",
        "blocked",
        "not done",
        "not complete",
        "partial",
        "incomplete",
        "needs",
        "failed",
        "stopped",
    ];
    let status = status.trim();
    NOT_DONE.iter().any(|prefix| status.starts_with(prefix))
}
