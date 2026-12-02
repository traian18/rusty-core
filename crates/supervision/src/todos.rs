//! Reading an `update_todos` call.

use serde_json::Value;

/// The step counts of a todo list.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TodoCounts {
    pub total: u64,
    pub completed: u64,
    pub cancelled: u64,
}

impl TodoCounts {
    pub(crate) fn of(arguments: &Value) -> Option<Self> {
        let todos = arguments.get("todos")?.as_array()?;
        let mut counts = Self::default();
        for todo in todos {
            counts.total += 1;
            match todo.get("status").and_then(Value::as_str) {
                Some("completed") => counts.completed += 1,
                Some("cancelled") => counts.cancelled += 1,
                _ => {}
            }
        }
        Some(counts)
    }

    /// More steps cancelled than completed (at least two, or none
    /// completed): the plan was dropped, not trimmed. In the Phase 0 replay
    /// this held in 43% of failed editing sessions and in no healthy one.
    pub(crate) fn dropped(self) -> bool {
        self.cancelled > self.completed && (self.cancelled >= 2 || self.completed == 0)
    }
}

/// The files and folders the plan's live items (not cancelled) name, as the
/// model wrote them: tokens with a `/` or a `name.ext` shape. Empty when no
/// item names one; then the plan says nothing about files.
pub(crate) fn plan_files(arguments: &Value) -> Vec<String> {
    let Some(todos) = arguments.get("todos").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut files: Vec<String> = todos
        .iter()
        .filter(|todo| todo.get("status").and_then(Value::as_str) != Some("cancelled"))
        .filter_map(|todo| todo.get("content").and_then(Value::as_str))
        .flat_map(file_tokens)
        .collect();
    files.sort();
    files.dedup();
    files
}

fn file_tokens(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| c.is_whitespace() || ",;()[]{}'\"`<>".contains(c))
        .map(|token| {
            token
                .trim_end_matches([':', '.', '!', '?'])
                .trim_start_matches("./")
                .replace('\\', "/")
        })
        .filter(|token| is_file_like(token))
}

fn is_file_like(token: &str) -> bool {
    if token.len() < 3 || token.contains("://") || token.starts_with('-') {
        return false;
    }
    let last = token.rsplit('/').next().unwrap_or(token);
    let named_file = last.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && (1..=6).contains(&ext.len())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
            && ext.chars().any(|c| c.is_ascii_alphabetic())
    });
    // A folder: `src/parser/`, or a path of three parts or more (`crates/a/src`).
    let folder = !token.contains("//")
        && token.chars().any(char::is_alphabetic)
        && (token.ends_with('/') || token.matches('/').count() >= 2);
    named_file || folder
}

/// Whether `path` (an edit's, possibly absolute) is one the plan names: the
/// same file, a file inside a named folder, or a bare file name.
pub(crate) fn plan_names(plan: &[String], path: &str) -> bool {
    let path = path.replace('\\', "/");
    let path = path.trim_start_matches("./");
    plan.iter().any(|named| {
        let named = named.trim_end_matches('/');
        path == named
            || path.ends_with(&format!("/{named}"))
            || path.starts_with(&format!("{named}/"))
            || path.contains(&format!("/{named}/"))
            || named.ends_with(&format!("/{path}"))
    })
}
