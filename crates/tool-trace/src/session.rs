//! One frida-trace run: its output, read as it comes, and its end.
//!
//! frida-trace prints a line per traced call (`  1234 ms  open() [libc]`,
//! indented by call depth) and a `/* TID 0x103 */` header when the thread
//! changes. It does not exit when the traced program does: it prints why
//! the session detached (`Process terminated`) and waits for Ctrl-C. So the
//! end is read from the output, and frida-trace is then interrupted.

use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use regex::Regex;
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::watch;

const MAX_KEPT: usize = 5000;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum State {
    /// Spawning or attaching, handlers being generated.
    Starting,
    Tracing,
    /// The program ended, frida-trace failed, or the trace was stopped.
    Ended {
        reason: String,
    },
}

#[derive(Default)]
struct Inner {
    state: Option<State>,
    started: Option<String>,
    handlers: usize,
    calls: usize,
    lines: VecDeque<String>,
    dropped: usize,
}

/// What the readers and the tool share.
pub struct Shared {
    inner: Mutex<Inner>,
    version: watch::Sender<u64>,
}

#[derive(Debug, Serialize)]
pub struct Output {
    pub lines: Vec<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub dropped: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub more: usize,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

fn patterns() -> &'static (Regex, Regex) {
    static PATTERNS: OnceLock<(Regex, Regex)> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        (
            Regex::new(r"^\s*\d+ ms\s").expect("call"),
            Regex::new(r"^(Process |Target process |Detached|Failed to |Unable to |Error: )")
                .expect("end"),
        )
    })
}

impl Shared {
    pub fn new() -> Arc<Self> {
        let (version, _) = watch::channel(0);
        Arc::new(Self {
            inner: Mutex::new(Inner {
                state: Some(State::Starting),
                ..Inner::default()
            }),
            version,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("trace state")
    }

    fn changed(&self) {
        self.version.send_modify(|v| *v += 1);
    }

    pub fn state(&self) -> State {
        self.lock().state.clone().unwrap_or(State::Starting)
    }

    pub fn is_over(&self) -> bool {
        matches!(self.state(), State::Ended { .. })
    }

    pub fn calls(&self) -> usize {
        self.lock().calls
    }

    pub fn started(&self) -> Option<String> {
        self.lock().started.clone()
    }

    pub fn handlers(&self) -> usize {
        self.lock().handlers
    }

    pub fn end(&self, reason: impl Into<String>) {
        let mut inner = self.lock();
        if !matches!(inner.state, Some(State::Ended { .. })) {
            inner.state = Some(State::Ended {
                reason: reason.into(),
            });
        }
        drop(inner);
        self.changed();
    }

    /// One line of frida-trace's output (`stderr` lines are its errors).
    pub fn push(&self, line: &str, stderr: bool) {
        let (call, end) = patterns();
        let text = line.trim_end();
        if text.trim().is_empty() || text.starts_with("Tip:") {
            return;
        }
        let mut inner = self.lock();
        if text.contains(": Auto-generated handler at") || text.contains(": Loaded handler at") {
            inner.handlers += 1;
        } else if text.starts_with("Started tracing") {
            inner.started = Some(text.split(". Web UI").next().unwrap_or(text).to_string());
            inner.state = Some(State::Tracing);
        } else if call.is_match(text) {
            inner.calls += 1;
            keep(&mut inner, text.to_string());
        } else if end.is_match(text.trim_start()) {
            inner.state = Some(State::Ended {
                reason: text.trim().to_string(),
            });
            keep(&mut inner, text.to_string());
        } else if text.trim_start().starts_with("/* TID") || stderr {
            keep(
                &mut inner,
                if stderr {
                    format!("[frida] {}", text.trim())
                } else {
                    text.to_string()
                },
            );
        }
        drop(inner);
        self.changed();
    }

    /// The lines since the last call (at most `max`), with `filter` applied.
    pub fn take(&self, max: usize, filter: Option<&str>) -> Output {
        let mut inner = self.lock();
        let dropped = std::mem::take(&mut inner.dropped);
        let wanted =
            |line: &String| filter.is_none_or(|f| line.to_lowercase().contains(&f.to_lowercase()));
        // Lines the filter leaves out stay for a later read.
        let mut lines = Vec::new();
        let mut kept = VecDeque::new();
        while let Some(line) = inner.lines.pop_front() {
            if lines.len() < max && wanted(&line) {
                lines.push(line);
            } else {
                kept.push_back(line);
            }
        }
        let more = kept.iter().filter(|l| wanted(l)).count();
        inner.lines = kept;
        Output {
            lines,
            dropped,
            more,
        }
    }

    /// Waits until `done` holds or `timeout` passes.
    pub async fn wait_until(&self, timeout: Duration, done: impl Fn(&State) -> bool) {
        let mut version = self.version.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;
        while !done(&self.state()) {
            if !matches!(
                tokio::time::timeout_at(deadline, version.changed()).await,
                Ok(Ok(()))
            ) {
                return;
            }
        }
    }
}

fn keep(inner: &mut Inner, line: String) {
    if inner.lines.len() == MAX_KEPT {
        inner.lines.pop_front();
        inner.dropped += 1;
    }
    inner.lines.push_back(line);
}

/// A running frida-trace.
pub struct TraceSession {
    pub target: String,
    pub shared: Arc<Shared>,
    child: Child,
}

impl TraceSession {
    pub fn start(
        frida: &Path,
        arguments: &[String],
        cwd: &Path,
        env: &std::collections::BTreeMap<String, String>,
        target: String,
    ) -> Result<Self, String> {
        // The spawned program inherits frida-trace's environment.
        let mut child = Command::new(frida)
            .args(arguments)
            .envs(env)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("could not run {}: {e}", frida.display()))?;
        let shared = Shared::new();
        if let Some(stdout) = child.stdout.take() {
            tokio::spawn(read(stdout, shared.clone(), false));
        }
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(read(stderr, shared.clone(), true));
        }
        Ok(Self {
            target,
            shared,
            child,
        })
    }

    /// Notices frida-trace exiting on its own (a failed spawn or attach).
    pub fn poll_exit(&mut self) {
        if let Ok(Some(status)) = self.child.try_wait() {
            self.shared.end(format!("frida-trace exited ({status})"));
        }
    }

    /// Interrupts frida-trace (its Ctrl-C: it detaches cleanly), then kills
    /// it if it lingers.
    pub async fn stop(&mut self, reason: &str) {
        if let Some(pid) = self.child.id() {
            let _ = Command::new("kill")
                .args(["-INT", &pid.to_string()])
                .status()
                .await;
        }
        if tokio::time::timeout(Duration::from_secs(3), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
        self.shared.end(reason);
    }
}

async fn read(stream: impl AsyncRead + Unpin, shared: Arc<Shared>, stderr: bool) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        shared.push(&line, stderr);
    }
    if !stderr {
        // Its output closed: frida-trace is gone (a failed spawn or attach).
        shared.end("frida-trace exited");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_are_counted_and_the_end_is_read_from_the_output() {
        let shared = Shared::new();
        shared.push(
            "open: Auto-generated handler at \"/w/__handlers__/libsystem_kernel.dylib/open.js\"",
            false,
        );
        shared.push(
            "Started tracing 1 function. Web UI available at http://localhost:52135/",
            false,
        );
        assert_eq!(shared.state(), State::Tracing);
        shared.push("           /* TID 0x103 */", false);
        shared.push("   120 ms  open() [libsystem_kernel.dylib]", false);
        shared.push("   121 ms     | open() [libsystem_kernel.dylib]", false);
        shared.push("Tip: Luma is the new UI", false);
        shared.push("Process terminated", false);
        assert_eq!(
            shared.state(),
            State::Ended {
                reason: "Process terminated".into()
            }
        );
        assert_eq!((shared.calls(), shared.handlers()), (2, 1));
        assert_eq!(
            shared.started().as_deref(),
            Some("Started tracing 1 function")
        );
        let output = shared.take(10, Some("open"));
        assert_eq!(output.lines.len(), 2);
    }

    #[test]
    fn a_failed_spawn_ends_the_trace() {
        let shared = Shared::new();
        shared.push(
            "Failed to spawn: unable to find executable at '/w/nope'",
            true,
        );
        assert!(shared.is_over());
    }
}
