//! The watchdog of a build attempt: notices an attempt that keeps working
//! without getting anywhere and stops it, so the task queue can undo it and
//! try a smaller task instead of letting it run for an hour.
//!
//! Layers:
//! - [`Limits`]: when to nudge and when to stop, per signal.
//! - [`Watchdog`]: the signals of one attempt, fed by every tool call. The
//!   counting is the shared run monitor's (`rusty-supervision`), which chat
//!   and goal runs use too; the watchdog adds the time limit, the refusals
//!   after a stop and the hard stop.
//! - [`WatchedRegistry`]: wraps the attempt's tools so every call reaches the
//!   watchdog, and adds its note to the tool's result.
//!
//! The signals come from tool calls only (no model is asked): the same file
//! edited or read over and over, edits that do not apply, project checks that
//! keep failing without fewer errors, and the size of the attempt. A nudge is
//! a note on the tool result; a stop is a note that asks for the final reply,
//! after which tools are refused, and a hard stop when the model still goes on.
//! The default limits sit between the healthy and the stuck build steps of
//! the 2026-10-25 traces (healthy: at most 143 calls, 44 edits and 12 reads
//! of one file, 6 failed edits, 2 failed checks in a row without progress).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use rusty_protocol::tools::{hinted_changes, hinted_check, ToolHint};
use rusty_runtime::traits::ToolRegistry;
#[cfg(test)]
use rusty_supervision::error_count;
use rusty_supervision::{
    output_text, Level, Limits as MonitorLimits, MonitorState, Threshold as MonitorThreshold,
};

/// The error code of an attempt the watchdog stopped.
pub(crate) const WATCHDOG_STOPPED: &str = "watchdog_stopped";

/// A nudge and a stop threshold for one signal.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Threshold {
    pub nudge: u32,
    pub stop: u32,
}

/// When the watchdog nudges and when it stops an attempt.
#[derive(Debug, Clone)]
pub(crate) struct Limits {
    pub tool_calls: Threshold,
    pub edits_of_one_file: Threshold,
    pub reads_of_one_file: Threshold,
    pub failed_edits: Threshold,
    /// Failed project checks in a row with no fewer errors than the best so far.
    pub checks_without_progress: Threshold,
    pub duration: Duration,
    /// Tool calls refused after a stop before the run is cancelled.
    pub refused_after_stop: u32,
    /// A planning step: it reads and writes a plan, so its notes ask for the
    /// plan, and it is only nudged, never stopped.
    pub planner: bool,
}

impl Limits {
    /// A task planner's limits: a nudge to write the plan after 40 calls
    /// (the healthy planners of the 2026-10-25 traces made 10-36) or the
    /// fourth read of one file; no stop, as a stopped planner has no plan.
    pub(crate) fn planner() -> Self {
        let never = Threshold {
            nudge: u32::MAX,
            stop: u32::MAX,
        };
        Self {
            tool_calls: Threshold {
                nudge: 40,
                stop: u32::MAX,
            },
            edits_of_one_file: never,
            reads_of_one_file: Threshold {
                nudge: 4,
                stop: u32::MAX,
            },
            failed_edits: never,
            checks_without_progress: never,
            duration: Duration::MAX,
            refused_after_stop: u32::MAX,
            planner: true,
        }
    }
}

impl Limits {
    /// The shared run monitor's limits for this attempt: the same notes and
    /// stops, and none of the chat-only signals or decision points.
    fn monitor_limits(&self) -> MonitorLimits {
        let level = |threshold: Threshold| {
            let at = |value: u32| match value {
                u32::MAX => MonitorThreshold::NEVER,
                value => u64::from(value),
            };
            MonitorThreshold::stop(at(threshold.nudge), at(threshold.stop))
        };
        MonitorLimits {
            tool_calls: level(self.tool_calls),
            edits_of_one_file: level(self.edits_of_one_file),
            reads_of_one_file: level(self.reads_of_one_file),
            failed_edits: level(self.failed_edits),
            checks_without_progress: level(self.checks_without_progress),
            // Guide only: the watchdog delivers no guides.
            same_check_failed: MonitorThreshold::OFF,
            planner: self.planner,
            ..MonitorLimits::attempt()
        }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            tool_calls: Threshold {
                nudge: 160,
                stop: 220,
            },
            edits_of_one_file: Threshold {
                nudge: 25,
                stop: 60,
            },
            reads_of_one_file: Threshold {
                nudge: 12,
                stop: 25,
            },
            failed_edits: Threshold { nudge: 6, stop: 12 },
            checks_without_progress: Threshold { nudge: 3, stop: 6 },
            duration: Duration::from_secs(30 * 60),
            refused_after_stop: 4,
            planner: false,
        }
    }
}

/// What the watchdog says about one tool call.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Verdict {
    Fine,
    Nudge(String),
    Stop(String),
}

#[derive(Default)]
struct Signals {
    /// The shared run monitor's counters (`rusty-supervision`).
    monitor: MonitorState,
    stopped: Option<String>,
    refused: u32,
    /// Time spent in `agent_wait`, which does not count as working.
    waited: Duration,
}

/// The signals of one build attempt.
pub(crate) struct Watchdog {
    limits: Limits,
    monitor_limits: MonitorLimits,
    started: Instant,
    signals: Mutex<Signals>,
    hard_stop: CancellationToken,
}

impl Watchdog {
    pub(crate) fn new(limits: Limits) -> Arc<Self> {
        Arc::new(Self {
            monitor_limits: limits.monitor_limits(),
            limits,
            started: Instant::now(),
            signals: Mutex::new(Signals::default()),
            hard_stop: CancellationToken::new(),
        })
    }

    /// Why the attempt was stopped, once it was.
    pub(crate) fn stopped(&self) -> Option<String> {
        self.signals.lock().unwrap().stopped.clone()
    }

    /// Fired when the model keeps calling tools after the stop.
    pub(crate) fn hard_stop(&self) -> CancellationToken {
        self.hard_stop.clone()
    }

    /// The agent waited this long for something outside the attempt.
    fn note_wait(&self, waited: Duration) {
        self.signals.lock().unwrap().waited += waited;
    }

    /// Before a call runs: refuses it when the attempt was stopped (or ran
    /// out of time), with the message the model gets instead of a result.
    fn refuse(&self) -> Option<String> {
        let mut signals = self.signals.lock().unwrap();
        let worked = self.started.elapsed().saturating_sub(signals.waited);
        if signals.stopped.is_none() && worked >= self.limits.duration {
            signals.stopped = Some(format!(
                "the attempt ran for more than {} minutes",
                self.limits.duration.as_secs() / 60
            ));
        }
        let reason = signals.stopped.clone()?;
        signals.refused += 1;
        if signals.refused >= self.limits.refused_after_stop {
            self.hard_stop.cancel();
        }
        Some(stop_note(&reason))
    }

    /// Records a finished call and says whether to nudge or stop. A stop
    /// wins over a nudge of the same call; of several nudges the first
    /// (the call count, then the file's) is given.
    #[cfg(test)]
    pub(crate) fn observe(
        &self,
        tool: &str,
        arguments: &Value,
        failed: bool,
        output: &Value,
    ) -> Verdict {
        self.observe_reported(tool, arguments, failed, output, &[])
    }

    /// [`Self::observe`] for a call that may report, in `hints`, edits and a
    /// check beyond its name (apply_changes): they count as the edits and
    /// check they are, so a combined call whose check failed is not a failed
    /// edit.
    pub(crate) fn observe_reported(
        &self,
        tool: &str,
        arguments: &Value,
        failed: bool,
        output: &Value,
        hints: &[ToolHint],
    ) -> Verdict {
        let mut signals = self.signals.lock().unwrap();
        let changed = hinted_changes(hints);
        let found = signals.monitor.on_reported_tool_result(
            &self.monitor_limits,
            tool,
            arguments,
            failed,
            &output_text(output),
            changed.as_deref(),
            hinted_check(hints).map(|(check, passed, _)| (check, passed)),
        );
        if let Some(signal) = found.iter().find(|signal| signal.level == Level::Stop) {
            let reason = format!(
                "{} ({} reached {})",
                signal.message.split(". ").next().unwrap_or(&signal.message),
                signal.key,
                signal.value
            );
            signals.stopped = Some(reason.clone());
            return Verdict::Stop(reason);
        }
        found
            .into_iter()
            .find(|signal| signal.level == Level::Note && signal.note().is_some())
            .map_or(Verdict::Fine, |signal| Verdict::Nudge(signal.message))
    }
}

fn stop_note(reason: &str) -> String {
    format!("The workflow stopped this attempt: {reason}. Do not call more tools. Reply now with status checkpoint: what you changed, what still fails and why, and what a smaller first step would be. The workflow will undo this attempt and plan the task again in smaller steps.")
}

/// Adds the watchdog's note to a tool result.
fn with_note(output: Value, note: &str) -> Value {
    match output {
        Value::String(text) => Value::String(format!("{text}\n\n[workflow] {note}")),
        Value::Object(mut fields) => {
            fields.insert("workflow_note".into(), Value::String(note.to_owned()));
            Value::Object(fields)
        }
        other => json!({ "result": other, "workflow_note": note }),
    }
}

/// An attempt's tools, each call watched.
pub(crate) struct WatchedRegistry {
    pub inner: Arc<dyn ToolRegistry>,
    pub watchdog: Arc<Watchdog>,
}

impl ToolRegistry for WatchedRegistry {
    fn register(
        &self,
        executor: Arc<dyn rusty_tool_api::ToolExecutor>,
    ) -> Result<(), rusty_tool_api::RegistrationError> {
        self.inner.register(executor)
    }

    fn get_executor(&self, tool_id: &str) -> Option<Arc<dyn rusty_tool_api::ToolExecutor>> {
        let inner = self.inner.get_executor(tool_id)?;
        Some(Arc::new(WatchedTool {
            name: tool_id.to_owned(),
            inner,
            watchdog: self.watchdog.clone(),
        }))
    }

    fn descriptors(&self) -> Vec<rusty_tool_api::ToolDescriptor> {
        self.inner.descriptors()
    }

    fn note_wait(&self, waited: Duration) {
        self.watchdog.note_wait(waited);
        self.inner.note_wait(waited);
    }
}

struct WatchedTool {
    name: String,
    inner: Arc<dyn rusty_tool_api::ToolExecutor>,
    watchdog: Arc<Watchdog>,
}

#[async_trait]
impl rusty_tool_api::ToolExecutor for WatchedTool {
    fn descriptor(&self) -> rusty_tool_api::ToolDescriptor {
        self.inner.descriptor()
    }

    fn call_timeout(&self, arguments: &Value, default: Duration) -> Option<Duration> {
        self.inner.call_timeout(arguments, default)
    }

    async fn execute(
        &self,
        input: rusty_tool_api::ToolInput,
        cancel: CancellationToken,
    ) -> Result<rusty_tool_api::ToolResult, rusty_tool_api::ToolError> {
        if let Some(refusal) = self.watchdog.refuse() {
            return Ok(rusty_tool_api::ToolResult {
                call_id: self.name.clone(),
                output: json!({ "error": refusal }),
                is_error: true,
                hints: Vec::new(),
            });
        }
        // A wait's checks are polling, not work: they are not counted.
        if rusty_runtime::wait_tool::is_wait_check(&input.arguments) {
            return self.inner.execute(input, cancel).await;
        }
        let arguments = input.arguments.clone();
        let mut result = self.inner.execute(input, cancel).await?;
        match self.watchdog.observe_reported(
            &self.name,
            &arguments,
            result.is_error,
            &result.output,
            &result.hints,
        ) {
            Verdict::Fine => {}
            Verdict::Nudge(note) => result.output = with_note(result.output, &note),
            Verdict::Stop(reason) => result.output = with_note(result.output, &stop_note(&reason)),
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests;
