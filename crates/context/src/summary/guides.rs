//! Keeps delivered approach guides in a summary (C23): the guides named in
//! the condensed messages and the previous summary become one
//! "Approach guides delivered: …" line, whatever the summarizer wrote.

use std::collections::BTreeSet;

use rusty_protocol::messages::{AgentMessage, ContentBlock};

const LINE_PREFIX: &str = "Approach guides delivered: ";
const HOST_MARKER: &str = "[approach guide: ";

/// `summary` with the guides line replaced by one listing every guide in
/// `previous` and `condensed`.
pub(super) fn with_guides_line(
    summary: String,
    previous: Option<&str>,
    condensed: &[AgentMessage],
) -> String {
    let mut guides = BTreeSet::new();
    for text in previous
        .into_iter()
        .chain(std::iter::once(summary.as_str()))
    {
        guides.extend(listed(text));
    }
    guides.extend(delivered_in(condensed));
    let mut kept: Vec<&str> = summary
        .lines()
        .filter(|line| !line.starts_with(LINE_PREFIX))
        .collect();
    while kept.last().is_some_and(|line| line.trim().is_empty()) {
        kept.pop();
    }
    let mut text = kept.join("\n");
    if !guides.is_empty() {
        let guides: Vec<String> = guides.into_iter().collect();
        text.push_str(&format!("\n\n{LINE_PREFIX}{}.", guides.join(", ")));
    }
    text
}

/// The `id vN` entries of a guides line in `text`.
fn listed(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix(LINE_PREFIX))
        .flat_map(|list| list.trim_end_matches('.').split(", "))
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Guides delivered in `messages`: host deliveries by their marker,
/// `approach_load` results by their `id` and `version`.
fn delivered_in(messages: &[AgentMessage]) -> Vec<String> {
    let loads: BTreeSet<_> = messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(|block| match block {
            // `approach.load` is the name older transcripts carry.
            ContentBlock::ToolUse { call }
                if matches!(call.name.as_str(), "approach_load" | "approach.load") =>
            {
                Some(call.id)
            }
            _ => None,
        })
        .collect();
    let mut guides = Vec::new();
    for block in messages.iter().flat_map(|message| &message.content) {
        let text = match block {
            ContentBlock::Text { text } => text.as_str(),
            ContentBlock::ToolResult { call_id, result } => {
                if loads.contains(call_id) {
                    guides.extend(loaded(&result.output_preview));
                }
                result.output_preview.as_str()
            }
            _ => continue,
        };
        guides.extend(host_markers(text));
    }
    guides
}

fn host_markers(text: &str) -> Vec<String> {
    text.match_indices(HOST_MARKER)
        .filter_map(|(at, _)| {
            let rest = &text[at + HOST_MARKER.len()..];
            let end = rest.find(',')?;
            Some(rest[..end].to_owned())
        })
        .collect()
}

fn loaded(output: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(output).ok()?;
    let id = value.get("id")?.as_str()?;
    let version = value.get("version")?.as_u64()?;
    value.get("text")?;
    Some(format!("{id} v{version}"))
}

#[cfg(test)]
mod tests {
    use rusty_protocol::ids::{MessageId, Timestamp, ToolCallId};
    use rusty_protocol::messages::MessageRole;
    use rusty_protocol::tools::{ToolCall, ToolResultSummary};

    use super::*;

    fn message(content: Vec<ContentBlock>) -> AgentMessage {
        AgentMessage {
            id: MessageId::new(),
            role: MessageRole::Tool,
            content,
            created_at: Timestamp::now(),
        }
    }

    fn result(call_id: ToolCallId, output: &str) -> ContentBlock {
        ContentBlock::ToolResult {
            call_id,
            result: ToolResultSummary {
                has_error: false,
                output_preview: output.to_owned(),
                hints: Vec::new(),
            },
        }
    }

    #[test]
    fn host_deliveries_and_loads_are_listed_once() {
        let load = ToolCallId::new();
        let messages = vec![
            message(vec![result(
                ToolCallId::new(),
                "ok\n\n[approach guide: debug-failing-check v3, because: checks_without_progress]\nbody",
            )]),
            message(vec![ContentBlock::ToolUse {
                call: ToolCall {
                    id: load,
                    name: "approach_load".into(),
                    arguments: serde_json::json!({ "id": "refactor-safely" }),
                },
            }]),
            message(vec![result(
                load,
                r#"{"id":"refactor-safely","title":"t","version":2,"text":"body"}"#,
            )]),
        ];
        let summary = with_guides_line(
            "The model fixed the parser.".into(),
            Some("Earlier.\n\nApproach guides delivered: split-long-method v1."),
            &messages,
        );
        assert_eq!(
            summary,
            "The model fixed the parser.\n\nApproach guides delivered: debug-failing-check v3, refactor-safely v2, split-long-method v1."
        );
    }

    #[test]
    fn a_summary_without_guides_is_unchanged() {
        let summary = with_guides_line("Nothing special.".into(), None, &[]);
        assert_eq!(summary, "Nothing special.");
    }
}
