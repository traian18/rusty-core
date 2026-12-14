use super::*;

use rusty_protocol::tools::{ToolCall, ToolResultSummary};

fn tool_pair(name: &str, output: &str) -> [AgentMessage; 2] {
    let id = ToolCallId::new();
    [
        AgentMessage {
            id: MessageId::new(),
            role: MessageRole::Assistant,
            content: vec![ContentBlock::ToolUse {
                call: ToolCall {
                    id,
                    name: name.to_string(),
                    arguments: serde_json::Value::Null,
                },
            }],
            created_at: Timestamp::now(),
        },
        AgentMessage {
            id: MessageId::new(),
            role: MessageRole::User,
            content: vec![ContentBlock::ToolResult {
                call_id: id,
                result: ToolResultSummary {
                    has_error: false,
                    output_preview: output.to_string(),
                    hints: Vec::new(),
                },
            }],
            created_at: Timestamp::now(),
        },
    ]
}

fn output_of(message: &AgentMessage) -> &str {
    match &message.content[0] {
        ContentBlock::ToolResult { result, .. } => &result.output_preview,
        _ => panic!("expected a tool result"),
    }
}

const STAMP: &str = r#"[rusty:condensed git-log · 18,294->4,960 chars · full output: job_output id="out-3f9c2a81d4e70b5a" (add pattern, or start_line and end_line, to read part)]"#;

#[test]
fn elision_keeps_the_recovery_stamp_of_condensed_output() {
    let mut messages = tool_pair(
        "run_command",
        &format!("{}\n{STAMP}", "a297ac4 subject\n".repeat(40)),
    );
    assert_eq!(
        elide_tool_results(&mut messages, 0, &Retention::default()),
        1
    );
    let stub = output_of(&messages[1]);
    assert!(stub.starts_with("[run_command result elided to save context"));
    assert!(stub.ends_with(&format!("…\n{STAMP}")));
}

#[test]
fn a_stub_is_never_elided_again() {
    let mut messages = tool_pair("run_command", &format!("{}\n{STAMP}", "x".repeat(2_000)));
    elide_tool_results(&mut messages, 0, &Retention::default());
    let once = output_of(&messages[1]).to_string();
    assert!(
        once.len() > ELIDE_MIN_CHARS,
        "the stamp makes the stub long enough to be picked again"
    );
    assert_eq!(
        elide_tool_results(&mut messages, 0, &Retention::default()),
        0
    );
    assert_eq!(output_of(&messages[1]), once);
}

#[test]
fn output_without_a_stamp_is_elided_as_before() {
    let mut messages = tool_pair("read_file", &"y".repeat(1_000));
    elide_tool_results(&mut messages, 0, &Retention::default());
    let stub = output_of(&messages[1]);
    assert!(stub.ends_with('…'));
    assert!(!stub.contains(STAMP_PREFIX));
}

#[test]
fn only_a_whole_stamp_line_counts() {
    assert_eq!(recovery_stamp(&format!("log\n{STAMP}\n")), Some(STAMP));
    assert_eq!(recovery_stamp("see [rusty:condensed x] inline"), None);
    assert_eq!(
        recovery_stamp(&format!("[rusty:{}]", "z".repeat(MAX_STAMP_CHARS))),
        None
    );
}

fn user(text: &str) -> AgentMessage {
    AgentMessage {
        id: MessageId::new(),
        role: MessageRole::User,
        content: vec![ContentBlock::Text {
            text: text.to_string(),
        }],
        created_at: Timestamp::now(),
    }
}

fn names(messages: &[AgentMessage]) -> Vec<String> {
    messages
        .iter()
        .map(|m| match &m.content[0] {
            ContentBlock::ToolUse { call } => call.name.clone(),
            ContentBlock::ToolResult { .. } => "result".into(),
            ContentBlock::Text { text } => text.clone(),
            _ => "?".into(),
        })
        .collect()
}

#[test]
fn an_anchored_task_keeps_its_latest_plan_through_a_drop() {
    let mut messages = vec![user("the task")];
    messages.extend(tool_pair("update_todos", "old plan"));
    messages.extend(tool_pair("read_file", "a"));
    messages.extend(tool_pair("update_todos", "current plan"));
    for _ in 0..4 {
        messages.extend(tool_pair("read_file", "b"));
    }
    let retention = Retention {
        anchor_first_user: true,
        ..Retention::default()
    };
    let dropped = drop_prefix(&mut messages, 2, &retention, truncation_note);
    assert_eq!(dropped, 10);
    let kept = names(&messages);
    assert_eq!(kept[0], "the task");
    assert!(kept[1].starts_with("[earlier conversation truncated"));
    assert_eq!(&kept[2..4], ["update_todos", "result"]);
    assert_eq!(output_of(&messages[3]), "current plan");
    assert_eq!(&kept[4..], ["read_file", "result"]);
}

#[test]
fn without_an_anchor_the_plan_may_be_dropped() {
    let mut messages = Vec::new();
    messages.extend(tool_pair("update_todos", "plan"));
    for _ in 0..3 {
        messages.extend(tool_pair("read_file", "b"));
    }
    drop_prefix(&mut messages, 2, &Retention::default(), truncation_note);
    assert!(names(&messages).iter().all(|name| name != "update_todos"));
}
