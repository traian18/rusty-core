use super::*;
use rusty_protocol::ids::{MessageId, Timestamp};
use rusty_protocol::messages::MessageRole;

fn text(role: MessageRole, text: String) -> AgentMessage {
    AgentMessage {
        id: MessageId::new(),
        role,
        content: vec![ContentBlock::Text { text }],
        created_at: Timestamp::now(),
    }
}

fn anchored() -> Retention {
    Retention {
        anchor_first_user: true,
        ..Retention::default()
    }
}

fn body(message: &AgentMessage) -> &str {
    match &message.content[0] {
        ContentBlock::Text { text } => text,
        other => panic!("expected text, got {other:?}"),
    }
}

#[test]
fn a_history_that_fits_is_left_alone() {
    let mut messages = vec![text(MessageRole::User, "hi".into())];
    assert!(!shrink_to(&mut messages, 100, &anchored()));
    assert_eq!(body(&messages[0]), "hi");
}

#[test]
fn an_anchored_prompt_larger_than_the_target_keeps_its_start_and_its_end() {
    let prompt = format!("START{}the current request", "é".repeat(40_000));
    let mut messages = vec![text(MessageRole::User, prompt)];
    assert!(shrink_to(&mut messages, 4_000, &anchored()));
    assert!(chars_of(&messages) <= 4_000, "{}", chars_of(&messages));
    assert!(body(&messages[0]).starts_with("START"));
    assert!(body(&messages[0]).ends_with("the current request"));
    assert!(body(&messages[0]).contains("characters omitted to fit the model"));
}

#[test]
fn old_turns_go_before_the_newest_are_shortened() {
    let mut messages: Vec<_> = (0..10)
        .map(|index| {
            text(
                MessageRole::Assistant,
                format!("{index}{}", "x".repeat(999)),
            )
        })
        .collect();
    assert!(shrink_to(&mut messages, 3_500, &Retention::default()));
    assert!(body(messages.last().unwrap()).starts_with('9'));
    assert_eq!(body(messages.last().unwrap()).len(), 1_000, "kept whole");
    assert!(chars_of(&messages) <= 3_500);
}

#[test]
fn only_the_longest_blocks_are_shortened() {
    let mut messages = vec![
        text(MessageRole::User, "short".into()),
        text(MessageRole::Assistant, "y".repeat(50_000)),
    ];
    clip_longest(&mut messages, 5_000);
    assert_eq!(body(&messages[0]), "short");
    assert!(chars_of(&messages) <= 5_000);
}
