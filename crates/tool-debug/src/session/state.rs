//! What the debuggee is doing, as the adapter's events tell it: running,
//! stopped (where and why), exited; and the output it printed, logpoint
//! messages included, read once by the tool.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::{mpsc, watch};

use crate::dap::{Event, CLOSED_EVENT};

/// The most output lines kept unread; older ones are counted, not kept.
pub const MAX_KEPT_LINES: usize = 5000;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RunState {
    Starting,
    Running,
    Stopped {
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        thread_id: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    Exited {
        #[serde(skip_serializing_if = "Option::is_none")]
        exit_code: Option<i64>,
    },
    Terminated,
}

impl RunState {
    pub fn is_over(&self) -> bool {
        matches!(self, Self::Exited { .. } | Self::Terminated)
    }

    pub fn is_stopped(&self) -> bool {
        matches!(self, Self::Stopped { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutputLine {
    pub category: String,
    pub text: String,
}

#[derive(Default)]
struct Output {
    lines: VecDeque<OutputLine>,
    /// Unread lines dropped because too many piled up.
    dropped: usize,
    /// A line not yet ended, per category.
    partial: HashMap<String, String>,
}

impl Output {
    fn push(&mut self, category: &str, chunk: &str) {
        let partial = self.partial.entry(category.to_string()).or_default();
        partial.push_str(chunk);
        while let Some(end) = partial.find('\n') {
            let line: String = partial.drain(..=end).collect();
            let text = line.trim_end_matches(['\n', '\r']).to_string();
            self.lines.push_back(OutputLine {
                category: category.to_string(),
                text,
            });
        }
        while self.lines.len() > MAX_KEPT_LINES {
            self.lines.pop_front();
            self.dropped += 1;
        }
    }

    fn flush(&mut self) {
        for (category, text) in self.partial.drain() {
            if !text.is_empty() {
                self.lines.push_back(OutputLine { category, text });
            }
        }
    }
}

struct Inner {
    run: RunState,
    initialized: bool,
    /// The adapter said `terminated` (or went away): no more output comes.
    ended: bool,
    output: Output,
}

/// The state, shared by the event pump and the tool.
pub struct Shared {
    inner: Mutex<Inner>,
    version: watch::Sender<u64>,
}

/// New output: the lines, and how many were dropped before them.
#[derive(Debug, Default, Serialize)]
pub struct NewOutput {
    pub lines: Vec<OutputLine>,
    #[serde(skip_serializing_if = "is_zero")]
    pub dropped: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub more: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                run: RunState::Starting,
                initialized: false,
                ended: false,
                output: Output::default(),
            }),
            version: watch::channel(0).0,
        })
    }

    pub fn run_state(&self) -> RunState {
        self.inner.lock().expect("state lock").run.clone()
    }

    pub fn initialized(&self) -> bool {
        self.inner.lock().expect("state lock").initialized
    }

    /// Marks the program running (after a continue or step request).
    pub fn set_running(&self) {
        self.change(|inner| {
            if !inner.run.is_over() {
                inner.run = RunState::Running;
            }
        });
    }

    /// Adds output that did not come as an event (the adapter's stderr).
    pub fn push_output(&self, category: &str, text: &str) {
        self.change(|inner| inner.output.push(category, text));
    }

    /// The last `max` unread lines of `categories`, without reading them.
    pub fn peek_tail(&self, categories: &[&str], max: usize) -> Vec<String> {
        let inner = self.inner.lock().expect("state lock");
        let mut lines: Vec<String> = inner
            .output
            .lines
            .iter()
            .filter(|l| categories.contains(&l.category.as_str()))
            .map(|l| l.text.clone())
            .collect();
        lines.extend(
            inner
                .output
                .partial
                .iter()
                .filter(|(c, t)| categories.contains(&c.as_str()) && !t.is_empty())
                .map(|(_, t)| t.clone()),
        );
        let skip = lines.len().saturating_sub(max);
        lines.split_off(skip)
    }

    /// Marks a started program running, unless an event already said more.
    pub fn mark_started(&self) {
        self.change(|inner| {
            if inner.run == RunState::Starting {
                inner.run = RunState::Running;
            }
        });
    }

    /// Up to `max` unread lines, oldest first, matching `filter` when given;
    /// the lines returned (and those filtered out) count as read.
    pub fn take_output(&self, max: usize, filter: Option<&str>) -> NewOutput {
        let mut inner = self.inner.lock().expect("state lock");
        if inner.run.is_over() {
            inner.output.flush();
        }
        let dropped = std::mem::take(&mut inner.output.dropped);
        let mut lines = Vec::new();
        while lines.len() < max {
            let Some(line) = inner.output.lines.pop_front() else {
                break;
            };
            if filter.is_none_or(|f| line.text.contains(f)) {
                lines.push(line);
            }
        }
        let more = match filter {
            None => inner.output.lines.len(),
            Some(f) => inner
                .output
                .lines
                .iter()
                .filter(|l| l.text.contains(f))
                .count(),
        };
        NewOutput {
            lines,
            dropped,
            more,
        }
    }

    /// Waits until `done` holds or `timeout` passes; true when it held.
    pub async fn wait_until(&self, timeout: Duration, done: impl Fn(&RunState) -> bool) -> bool {
        let mut version = self.version.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if done(&self.inner.lock().expect("state lock").run) {
                return true;
            }
            match tokio::time::timeout_at(deadline, version.changed()).await {
                Ok(Ok(())) => {}
                _ => return done(&self.inner.lock().expect("state lock").run),
            }
        }
    }

    /// After the program exits, waits (at most `timeout`) for the adapter's
    /// `terminated`, so output still in flight is collected.
    pub async fn wait_ended(&self, timeout: Duration) {
        let mut version = self.version.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        while !self.inner.lock().expect("state lock").ended {
            if !matches!(
                tokio::time::timeout_at(deadline, version.changed()).await,
                Ok(Ok(()))
            ) {
                return;
            }
        }
    }

    /// Waits for the adapter's `initialized` event.
    pub async fn wait_initialized(&self, timeout: Duration) -> bool {
        let mut version = self.version.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.initialized() {
                return true;
            }
            if self.run_state().is_over() {
                return false;
            }
            if !matches!(
                tokio::time::timeout_at(deadline, version.changed()).await,
                Ok(Ok(()))
            ) {
                return self.initialized();
            }
        }
    }

    fn change(&self, apply: impl FnOnce(&mut Inner)) {
        apply(&mut self.inner.lock().expect("state lock"));
        self.version.send_modify(|v| *v += 1);
    }

    /// Updates the state from one adapter event.
    pub fn apply(&self, event: &Event) {
        let body = &event.body;
        self.change(|inner| match event.event.as_str() {
            "initialized" => inner.initialized = true,
            "output" => {
                // debugpy sends logpoint messages as stdout with the source
                // that printed them; kept apart, they never split a line the
                // program is in the middle of printing.
                let category = if body.get("source").is_some() {
                    "logpoint"
                } else {
                    body["category"].as_str().unwrap_or("console")
                };
                if category != "telemetry" {
                    inner
                        .output
                        .push(category, body["output"].as_str().unwrap_or_default());
                }
            }
            "stopped" => {
                inner.run = RunState::Stopped {
                    reason: body["reason"].as_str().unwrap_or("unknown").to_string(),
                    thread_id: body["threadId"].as_i64(),
                    description: body["description"]
                        .as_str()
                        .or_else(|| body["text"].as_str())
                        .map(str::to_string),
                };
            }
            "continued" if !inner.run.is_over() => inner.run = RunState::Running,
            "exited" => {
                inner.run = RunState::Exited {
                    exit_code: body["exitCode"].as_i64(),
                };
            }
            "terminated" | CLOSED_EVENT => {
                inner.ended = true;
                if !matches!(inner.run, RunState::Exited { .. }) {
                    inner.run = RunState::Terminated;
                }
            }
            _ => {}
        });
    }
}

/// Keeps the adapter's stderr as output of category `adapter`.
pub fn drain_stderr(shared: Arc<Shared>, stderr: tokio::process::ChildStderr) {
    use tokio::io::AsyncReadExt;
    tokio::spawn(async move {
        let mut stderr = stderr;
        let mut buffer = [0u8; 4096];
        while let Ok(read) = stderr.read(&mut buffer).await {
            if read == 0 {
                break;
            }
            shared.push_output("adapter", &String::from_utf8_lossy(&buffer[..read]));
        }
    });
}

/// Feeds every adapter event into `shared` until the adapter is gone.
pub fn pump(shared: Arc<Shared>, mut events: mpsc::UnboundedReceiver<Event>) {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            shared.apply(&event);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(name: &str, body: serde_json::Value) -> Event {
        Event {
            event: name.to_string(),
            body,
        }
    }

    #[test]
    fn output_is_split_into_lines_across_chunks_and_read_once() {
        let shared = Shared::new();
        shared.apply(&event(
            "output",
            json!({"category": "stdout", "output": "hel"}),
        ));
        shared.apply(&event(
            "output",
            json!({"category": "stdout", "output": "lo\nwor"}),
        ));
        shared.apply(&event(
            "output",
            json!({"category": "console", "output": "hit x=1\n"}),
        ));
        shared.apply(&event(
            "output",
            json!({"category": "telemetry", "output": "noise\n"}),
        ));
        let first = shared.take_output(10, None);
        let texts: Vec<_> = first.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["hello", "hit x=1"]);
        assert!(shared.take_output(10, None).lines.is_empty());
        shared.apply(&event("exited", json!({"exitCode": 0})));
        assert_eq!(shared.take_output(10, None).lines[0].text, "wor");
    }

    #[test]
    fn logpoint_messages_never_split_a_line_being_printed() {
        let shared = Shared::new();
        shared.apply(&event(
            "output",
            json!({"category": "stdout", "output": "result"}),
        ));
        shared.apply(&event(
            "output",
            json!({"category": "stdout", "output": "i=3\n", "source": {}}),
        ));
        shared.apply(&event(
            "output",
            json!({"category": "stdout", "output": " 6\n"}),
        ));
        let read = shared.take_output(10, None);
        let lines: Vec<_> = read
            .lines
            .iter()
            .map(|l| (l.category.as_str(), l.text.as_str()))
            .collect();
        assert_eq!(lines, [("logpoint", "i=3"), ("stdout", "result 6")]);
    }

    #[test]
    fn exited_survives_the_terminated_that_follows() {
        let shared = Shared::new();
        shared.apply(&event(
            "stopped",
            json!({"reason": "breakpoint", "threadId": 7}),
        ));
        assert!(shared.run_state().is_stopped());
        shared.apply(&event("exited", json!({"exitCode": 3})));
        shared.apply(&event("terminated", json!({})));
        assert_eq!(shared.run_state(), RunState::Exited { exit_code: Some(3) });
    }

    #[test]
    fn too_much_unread_output_is_counted_not_kept() {
        let shared = Shared::new();
        for n in 0..MAX_KEPT_LINES + 5 {
            shared.apply(&event(
                "output",
                json!({"category": "stdout", "output": format!("{n}\n")}),
            ));
        }
        let read = shared.take_output(3, None);
        assert_eq!(read.dropped, 5);
        assert_eq!(read.lines[0].text, "5");
        assert_eq!(read.more, MAX_KEPT_LINES - 3);
    }

    #[tokio::test]
    async fn a_waiter_wakes_on_the_stop() {
        let shared = Shared::new();
        let waiter = {
            let shared = shared.clone();
            tokio::spawn(async move {
                shared
                    .wait_until(Duration::from_secs(5), RunState::is_stopped)
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        shared.apply(&event("stopped", json!({"reason": "pause"})));
        assert!(waiter.await.unwrap());
    }
}
