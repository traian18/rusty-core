//! Making a history fit a size it must not exceed.
//!
//! The other tiers never touch a protected message or the newest one, so a history whose first
//! request or last tool result is larger than the window stays too large. This one ends by
//! shortening the longest blocks, whatever they are, until the rest fits.

use rusty_protocol::messages::{AgentMessage, ContentBlock};

use super::{drop_prefix, elide_tool_results, truncation_note, Retention};
use crate::providers::message_char_len;

/// Newest messages whose tool output is not elided before older ones are dropped.
const PROTECT_TAIL: usize = 4;
/// A block is never shortened below this.
const MIN_BLOCK_CHARS: usize = 400;
/// Share of a shortened block kept from its start, in percent. The end keeps the rest: that is
/// where a prompt states the current request, and where command output states its result.
const HEAD_PERCENT: usize = 25;

pub(crate) fn chars_of(messages: &[AgentMessage]) -> usize {
    messages.iter().map(message_char_len).sum()
}

/// How many of the newest messages, at most `most`, fit in `target_chars`; never fewer than one.
pub(crate) fn newest_that_fit(
    messages: &[AgentMessage],
    most: usize,
    target_chars: usize,
) -> usize {
    let mut kept = messages.len().min(most.max(1));
    while kept > 1 && chars_of(&messages[messages.len() - kept..]) > target_chars {
        kept -= 1;
    }
    kept
}

/// Shrinks `messages` to about `target_chars`: elides old tool output, drops the oldest messages,
/// then shortens what is left. Returns whether anything changed.
pub(crate) fn shrink_to(
    messages: &mut Vec<AgentMessage>,
    target_chars: usize,
    retention: &Retention,
) -> bool {
    let before = chars_of(messages);
    if before <= target_chars {
        return false;
    }
    elide_tool_results(messages, PROTECT_TAIL, retention);
    if chars_of(messages) > target_chars {
        let keep = newest_that_fit(messages, messages.len(), target_chars);
        drop_prefix(messages, keep, retention, truncation_note);
    }
    clip_longest(messages, target_chars);
    chars_of(messages) < before
}

/// Shortens the longest text and tool-result blocks to a common length that makes the total fit.
/// Shorter blocks stay whole, and so do tool-call arguments and images, which cannot be cut.
pub(crate) fn clip_longest(messages: &mut [AgentMessage], target_chars: usize) {
    let total = chars_of(messages);
    if total <= target_chars {
        return;
    }
    let mut lengths: Vec<usize> = messages
        .iter()
        .flat_map(|message| &message.content)
        .filter_map(clippable)
        .map(str::len)
        .collect();
    let fixed = total - lengths.iter().sum::<usize>();
    let cap = common_cap(&mut lengths, target_chars.saturating_sub(fixed)).max(MIN_BLOCK_CHARS);
    for block in messages.iter_mut().flat_map(|message| &mut message.content) {
        if let Some(text) = clippable_mut(block) {
            if text.len() > cap {
                *text = clip_middle(text, cap);
            }
        }
    }
}

/// The largest cap for which the capped lengths sum to at most `budget`.
fn common_cap(lengths: &mut [usize], budget: usize) -> usize {
    lengths.sort_unstable();
    let mut left = budget;
    for (index, &length) in lengths.iter().enumerate() {
        let share = left / (lengths.len() - index);
        if length > share {
            return share;
        }
        left -= length;
    }
    usize::MAX
}

fn clippable(block: &ContentBlock) -> Option<&str> {
    match block {
        ContentBlock::Text { text } => Some(text),
        ContentBlock::ToolResult { result, .. } => Some(&result.output_preview),
        ContentBlock::ToolUse { .. } | ContentBlock::Image { .. } => None,
    }
}

fn clippable_mut(block: &mut ContentBlock) -> Option<&mut String> {
    match block {
        ContentBlock::Text { text } => Some(text),
        ContentBlock::ToolResult { result, .. } => Some(&mut result.output_preview),
        ContentBlock::ToolUse { .. } | ContentBlock::Image { .. } => None,
    }
}

/// `text` without its middle, at most about `cap` bytes, cut at character boundaries.
fn clip_middle(text: &str, cap: usize) -> String {
    let note_len = 64;
    let room = cap.saturating_sub(note_len);
    let mut head = room * HEAD_PERCENT / 100;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - (room - room * HEAD_PERCENT / 100);
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "{}\n[… {} characters omitted to fit the model …]\n{}",
        &text[..head],
        tail - head,
        &text[tail..]
    )
}

#[cfg(test)]
mod tests;
