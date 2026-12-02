//! Reading tool arguments and results.

use serde_json::Value;

/// The file a call works on: its `path` or `file_path` argument.
pub(crate) fn file_argument(arguments: &Value) -> Option<String> {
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
pub(crate) fn is_edit(tool: &str) -> bool {
    matches!(tool, "edit_file" | "write_file" | "fs.edit" | "fs.write")
}

pub(crate) fn is_read(tool: &str) -> bool {
    matches!(tool, "read_file" | "fs.read")
}

pub(crate) fn is_check(tool: &str) -> bool {
    tool == "run_check"
}

/// Bookkeeping tools: calling them twice in a row is not a loop.
pub(crate) fn is_bookkeeping(tool: &str) -> bool {
    matches!(tool, "update_todos" | "report_progress" | "job_output")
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
