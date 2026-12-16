//! Guides the request itself calls for: at run start, the guide whose
//! `task:` phrases the request names ("add tests", "too slow", "refactor")
//! goes with the request, so a guide for a kind of task arrives before the
//! work starts rather than only once the run is stuck. Only the best match
//! is delivered; the others are named. A guide already given earlier in the
//! conversation (its marker is still in the messages) is not sent again,
//! and a workflow step that named its own guides gets none of these.

use rusty_protocol::approaches::{ApproachGuide, ApproachTrigger, DeliveryTrigger};
use rusty_protocol::effects::AgentEffect;
use rusty_protocol::messages::{AgentMessage, ContentBlock, MessageRole};

use crate::agent::Agent;

/// The label a host puts before each turn when it folds earlier turns into
/// the run's message (the IDE's chats): only the newest request is matched.
const TURN_LABEL: &str = "User: ";
/// The marker a host delivery starts with (see `deliver::host_text`).
const HOST_MARKER: &str = "[approach guide: ";
/// The line a summary keeps for guides delivered before it (context crate).
const SUMMARY_PREFIX: &str = "Approach guides delivered: ";

impl Agent {
    /// After the run's user message is in place: deliver the guide its text
    /// matches best, appended to that message.
    pub(in crate::transitions) fn deliver_task_guide(&mut self, effects: &mut Vec<AgentEffect>) {
        if !self.state.approaches.host_delivery() {
            return;
        }
        let ledger = &self.state.behavior.run.approaches;
        if ledger
            .delivered
            .iter()
            .any(|guide| guide.trigger == DeliveryTrigger::Step)
        {
            return;
        }
        let Some(request) = self
            .state
            .messages
            .last()
            .filter(|m| m.role == MessageRole::User)
        else {
            return;
        };
        let text = request_text(request);
        let earlier = &self.state.messages[..self.state.messages.len() - 1];
        let mut ranked: Vec<(usize, Vec<String>, ApproachGuide)> = self
            .state
            .approaches
            .index
            .guides
            .iter()
            .filter(|guide| !given_before(earlier, &guide.id))
            .filter_map(|guide| {
                let phrases = matched_phrases(guide, &text);
                (!phrases.is_empty()).then(|| (phrases.len(), phrases, guide.clone()))
            })
            .collect();
        if ranked.is_empty() {
            return;
        }
        ranked.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.2.priority.cmp(&a.2.priority))
                .then_with(|| a.2.id.cmp(&b.2.id))
        });
        let detail = format!("the request mentions \"{}\"", ranked[0].1.join("\", \""));
        let candidates: Vec<ApproachGuide> =
            ranked.into_iter().map(|(_, _, guide)| guide).collect();
        let Some(text) = self.deliver_by_host(&candidates, DeliveryTrigger::Task, &detail, effects)
        else {
            return;
        };
        if let Some(message) = self.state.messages.last_mut() {
            message.content.push(ContentBlock::Text { text });
        }
    }
}

/// The request in `message`, lowercased, with runs of whitespace as one
/// space so a phrase matches across line breaks.
fn request_text(message: &AgentMessage) -> String {
    let joined: Vec<&str> = message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    normalize(newest_turn(&joined.join("\n")))
}

/// The part of `text` after its last line that starts with [`TURN_LABEL`],
/// or all of it: earlier turns, a working set and a plan reminder folded in
/// ahead of the request must not pick the guide.
fn newest_turn(text: &str) -> &str {
    let at = text
        .match_indices(TURN_LABEL)
        .filter(|(at, _)| *at == 0 || text[..*at].ends_with('\n'))
        .map(|(at, _)| at + TURN_LABEL.len())
        .last();
    at.map_or(text, |at| &text[at..])
}

fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
        .replace('\u{2019}', "'")
}

/// The guide's task phrases found in `text`, in the guide's order.
fn matched_phrases(guide: &ApproachGuide, text: &str) -> Vec<String> {
    guide
        .triggers
        .iter()
        .filter_map(|trigger| match trigger {
            ApproachTrigger::Task(phrase) => Some(normalize(phrase)),
            _ => None,
        })
        .filter(|phrase| !phrase.is_empty() && contains_phrase(text, phrase))
        .collect()
}

/// Whether `phrase` occurs in `text` as whole words: the characters around
/// it are not letters or digits (so "test" does not match "latest").
fn contains_phrase(text: &str, phrase: &str) -> bool {
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    text.match_indices(phrase).any(|(at, found)| {
        let before = text[..at].chars().next_back();
        let after = text[at + found.len()..].chars().next();
        let edge_before = !phrase.starts_with(char::is_alphanumeric) || !word(before);
        let edge_after = !phrase.ends_with(char::is_alphanumeric) || !word(after);
        edge_before && edge_after
    })
}

/// Whether an earlier message (or a summary of earlier ones) already carries
/// guide `id`.
fn given_before(messages: &[AgentMessage], id: &str) -> bool {
    let marker = format!("{HOST_MARKER}{id} v");
    let listed = format!("{id} v");
    messages
        .iter()
        .flat_map(|message| &message.content)
        .any(|block| {
            let text = match block {
                ContentBlock::Text { text } => text.as_str(),
                ContentBlock::ToolResult { result, .. } => result.output_preview.as_str(),
                _ => return false,
            };
            text.contains(&marker)
                || text
                    .lines()
                    .filter_map(|line| line.strip_prefix(SUMMARY_PREFIX))
                    .any(|list| list.split(", ").any(|entry| entry.starts_with(&listed)))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrases_match_whole_words_only() {
        assert!(contains_phrase(
            "please add tests for the parser",
            "add tests"
        ));
        assert!(contains_phrase("it's slow.", "slow"));
        assert!(!contains_phrase("the latest build", "test"));
        assert!(!contains_phrase("slowly", "slow"));
        assert!(contains_phrase("look at the .so file", ".so"));
        assert!(contains_phrase("a bug", "bug"));
        assert!(!contains_phrase("debug it", "bug"));
    }

    #[test]
    fn only_the_newest_turn_is_the_request() {
        let folded =
            "User: add tests\n\nAssistant: Done.\n\n## Working set\nslow.rs\n\nUser: rename it";
        assert_eq!(newest_turn(folded), "rename it");
        assert_eq!(newest_turn("make it faster"), "make it faster");
        assert_eq!(newest_turn("Note to User: hi"), "Note to User: hi");
    }

    #[test]
    fn whitespace_and_case_are_ignored() {
        assert_eq!(normalize("Add\n  Tests"), "add tests");
        assert_eq!(normalize("It doesn\u{2019}t work"), "it doesn't work");
    }
}
