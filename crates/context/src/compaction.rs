//! Pure message-list compaction primitives shared by the compaction providers.
//!
//! Three tiers, cheapest first:
//! 1. [`elide_tool_results`] shrinks bulky old tool output to a short stub.
//! 2. [`drop_prefix`] drops the oldest messages, only at tool-pair-safe cut
//!    points.
//! 3. Pinned messages (and optionally the first user message) survive both.
//!
//! `fit` is the last resort when those leave a history that is still too large.

use std::collections::{HashMap, HashSet};

mod fit;

pub(crate) use fit::{chars_of, clip_longest, newest_that_fit, shrink_to};

use rusty_protocol::ids::{MessageId, Timestamp, ToolCallId};
use rusty_protocol::messages::{AgentMessage, ContentBlock, MessageRole};

/// Tool results at or below this size are left alone — a stub would not save much.
const ELIDE_MIN_CHARS: usize = 256;
/// Head of the original output kept in the stub so the gist survives.
const ELIDE_HEAD_CHARS: usize = 120;
/// Words every elision stub contains, so a stub is never elided again.
const ELIDED_MARK: &str = "result elided to save context";
/// A recovery stamp: one line a host puts on output it already shortened,
/// naming how to read the original back, such as
/// `[rusty:condensed git-log · 18,294->4,960 chars · full output: job_output id="out-…"]`.
/// The grammar is shared with rusty-ide's `tokenOptimizations/safeguards/stamps.ts`.
const STAMP_PREFIX: &str = "[rusty:";
/// Longer lines are not taken for a stamp.
const MAX_STAMP_CHARS: usize = 400;

/// The last recovery stamp in `output`, if it has one.
fn recovery_stamp(output: &str) -> Option<&str> {
    output.lines().rev().map(str::trim_end).find(|line| {
        line.starts_with(STAMP_PREFIX) && line.ends_with(']') && line.len() <= MAX_STAMP_CHARS
    })
}

fn is_elision_stub(output: &str) -> bool {
    output.starts_with('[') && output.contains(ELIDED_MARK)
}

/// Messages that must survive compaction regardless of age.
#[derive(Debug, Clone, Default)]
pub struct Retention {
    pub pinned: HashSet<MessageId>,
    /// Also keep the first user message (normally the original task) and
    /// the latest `update_todos` call (the current plan), so a long run still
    /// sees what it was asked and which steps are open after its history is
    /// compacted. Runs that lose the goal after compaction are a reported
    /// failure of long agent runs (supervisor design, gap G3).
    pub anchor_first_user: bool,
}

/// The tool whose latest call is the run's current plan.
const PLAN_TOOL: &str = "update_todos";

impl Retention {
    pub(crate) fn is_protected(&self, messages: &[AgentMessage], index: usize) -> bool {
        let message = &messages[index];
        if self.pinned.contains(&message.id) || is_summary(message) {
            return true;
        }
        self.anchor_first_user
            && message.role == MessageRole::User
            && !messages[..index]
                .iter()
                .any(|earlier| earlier.role == MessageRole::User)
    }
}

/// Opening text of every summary message. A summary already stands for the
/// history it replaced, so no tier may drop or elide it.
pub(crate) const SUMMARY_MARKER: &str = "[summary of earlier conversation";

fn is_summary(message: &AgentMessage) -> bool {
    message.role == MessageRole::System
        && matches!(message.content.first(), Some(ContentBlock::Text { text }) if text.starts_with(SUMMARY_MARKER))
}

/// Replaces large tool results outside the last `protect_tail` messages with a
/// stub naming the tool and size. Returns how many results were elided.
///
/// A stub keeps the output's recovery stamp, so output a host already
/// shortened stays recoverable after it is elided, and a stub is never
/// elided again: two lossy passes do not stack.
pub fn elide_tool_results(
    messages: &mut [AgentMessage],
    protect_tail: usize,
    retention: &Retention,
) -> usize {
    let names: HashMap<ToolCallId, String> = messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|block| match block {
            ContentBlock::ToolUse { call } => Some((call.id, call.name.clone())),
            _ => None,
        })
        .collect();

    let end = messages.len().saturating_sub(protect_tail);
    let mut elided = 0;
    for index in 0..end {
        if retention.is_protected(messages, index) {
            continue;
        }
        for block in &mut messages[index].content {
            let ContentBlock::ToolResult { call_id, result } = block else {
                continue;
            };
            let len = result.output_preview.len();
            if len <= ELIDE_MIN_CHARS || is_elision_stub(&result.output_preview) {
                continue;
            }
            let tool = names.get(call_id).map_or("tool", String::as_str);
            let head: String = result
                .output_preview
                .chars()
                .take(ELIDE_HEAD_CHARS)
                .collect();
            let stamp = recovery_stamp(&result.output_preview)
                .map(|stamp| format!("\n{stamp}"))
                .unwrap_or_default();
            result.output_preview = format!(
                "[{tool} {ELIDED_MARK} — {len} chars{}] {head}…{stamp}",
                if result.has_error { ", error" } else { "" }
            );
            elided += 1;
        }
    }
    elided
}

fn tool_use_ids(message: &AgentMessage) -> impl Iterator<Item = ToolCallId> + '_ {
    message.content.iter().filter_map(|block| match block {
        ContentBlock::ToolUse { call } => Some(call.id),
        _ => None,
    })
}

fn tool_result_ids(message: &AgentMessage) -> impl Iterator<Item = ToolCallId> + '_ {
    message.content.iter().filter_map(|block| match block {
        ContentBlock::ToolResult { call_id, .. } => Some(*call_id),
        _ => None,
    })
}

/// Keeps the last `keep` messages plus protected ones, dropping the rest and
/// inserting `note(dropped)` where the gap is. The kept set is closed over tool
/// pairs: a kept `ToolResult` always keeps its `ToolUse` message and vice versa,
/// so the cut point moves earlier rather than orphaning either half.
///
/// Returns the number of messages dropped (0 means `messages` is unchanged).
pub fn drop_prefix(
    messages: &mut Vec<AgentMessage>,
    keep: usize,
    retention: &Retention,
    note: impl FnOnce(usize) -> AgentMessage,
) -> usize {
    if messages.len() <= keep {
        return 0;
    }
    let mut kept = initially_kept(messages, keep, retention);
    close_over_tool_pairs(messages, &mut kept);
    let dropped = kept.iter().filter(|k| !**k).count();
    if dropped == 0 {
        return 0;
    }
    *messages = without_dropped(std::mem::take(messages), &kept, dropped, note);
    dropped
}

/// The messages kept before pairing: the last `keep` and every protected one.
fn initially_kept(messages: &[AgentMessage], keep: usize, retention: &Retention) -> Vec<bool> {
    let len = messages.len();
    let plan = retention
        .anchor_first_user
        .then(|| latest_plan(messages))
        .flatten();
    (0..len)
        .map(|index| {
            index >= len - keep || Some(index) == plan || retention.is_protected(messages, index)
        })
        .collect()
}

/// The index of the message with the latest `update_todos` call.
fn latest_plan(messages: &[AgentMessage]) -> Option<usize> {
    messages.iter().rposition(|message| {
        message
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::ToolUse { call } if call.name == PLAN_TOOL))
    })
}

/// Keeps both halves of every tool call that has one half kept, until the set is stable.
fn close_over_tool_pairs(messages: &[AgentMessage], kept: &mut [bool]) {
    let mut owner_of_use: HashMap<ToolCallId, usize> = HashMap::new();
    let mut owner_of_result: HashMap<ToolCallId, usize> = HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        owner_of_use.extend(tool_use_ids(message).map(|id| (id, index)));
        owner_of_result.extend(tool_result_ids(message).map(|id| (id, index)));
    }
    loop {
        let mut changed = false;
        for index in 0..messages.len() {
            if !kept[index] {
                continue;
            }
            let message = &messages[index];
            let partners = tool_result_ids(message)
                .filter_map(|id| owner_of_use.get(&id))
                .chain(tool_use_ids(message).filter_map(|id| owner_of_result.get(&id)));
            for &partner in partners {
                if !kept[partner] {
                    kept[partner] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            return;
        }
    }
}

/// The kept messages, with `note(dropped)` before the first kept message that follows a dropped
/// one (or at the end when the dropped ones were last).
fn without_dropped(
    messages: Vec<AgentMessage>,
    kept: &[bool],
    dropped: usize,
    note: impl FnOnce(usize) -> AgentMessage,
) -> Vec<AgentMessage> {
    let mut out = Vec::with_capacity(messages.len() - dropped + 1);
    let mut note = Some(note);
    let mut pending_gap = false;
    for (message, keep_it) in messages.into_iter().zip(kept) {
        if !keep_it {
            pending_gap = true;
            continue;
        }
        if pending_gap {
            if let Some(make) = note.take() {
                out.push(make(dropped));
            }
            pending_gap = false;
        }
        out.push(message);
    }
    if let Some(make) = note.take() {
        out.push(make(dropped));
    }
    out
}

/// Builds the synthetic system note marking dropped history.
pub fn truncation_note(dropped: usize) -> AgentMessage {
    AgentMessage {
        id: MessageId::new(),
        role: MessageRole::System,
        content: vec![ContentBlock::Text {
            text: format!("[earlier conversation truncated — {dropped} message(s) omitted]"),
        }],
        created_at: Timestamp::now(),
    }
}

#[cfg(test)]
mod tests;
