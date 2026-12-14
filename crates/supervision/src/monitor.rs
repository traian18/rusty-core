//! The counters of one run and what crosses a level.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::limits::{Limits, Threshold};
use crate::signal::{Level, Signal, SignalKind};
use crate::text::{
    error_count, file_argument, is_bookkeeping, is_check, is_edit, is_read, status_not_done,
};
use crate::todos::{plan_files, plan_names, TodoCounts};

/// The monitor's counters for one run. Durable: an agent restored mid-run
/// keeps them, so a note is never given twice.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorState {
    calls: u64,
    edits: BTreeMap<String, u64>,
    reads: BTreeMap<String, u64>,
    failed_edits: u64,
    /// The fewest errors each check (by its arguments) has reported.
    best_check_errors: BTreeMap<String, u64>,
    checks_without_progress: u64,
    /// Failures of each check (by its arguments) since it last passed.
    check_failures: BTreeMap<String, u64>,
    error_streak: u64,
    /// The latest non-bookkeeping call (tool and arguments) and how many
    /// times in a row it was made.
    last_call: Option<String>,
    repeated: u64,
    tokens_since_edit: u64,
    /// The most steps any `update_todos` of this run cancelled while dropping the plan.
    todos_cancelled: u64,
    final_not_done: u64,
    /// The files the latest plan names; empty while it names none.
    plan_files: Vec<String>,
    /// `key@level` of every level already reported, so each is reported once.
    given: BTreeSet<String>,
}

/// A counter's reading: which signal, under which key, at which value,
/// against which threshold, and the note the model is shown.
struct Reading {
    kind: SignalKind,
    key: String,
    value: u64,
    threshold: Threshold,
    message: String,
}

impl MonitorState {
    /// A model request went out with `input_tokens` of input.
    pub fn on_request(&mut self, limits: &Limits, input_tokens: u64) -> Vec<Signal> {
        self.tokens_since_edit = self.tokens_since_edit.saturating_add(input_tokens);
        let thousands = self.tokens_since_edit / 1_000;
        let reading = Reading {
            kind: SignalKind::TokensSinceEdit,
            key: "tokens_since_edit".into(),
            value: thousands,
            threshold: limits.tokens_since_edit_k,
            message: format!("About {}k tokens have gone to the model since the last change to a file. If the task needs changes, make the first one now from what you already know; if it is a question, answer it.", thousands),
        };
        self.crossed(vec![reading])
    }

    /// A tool call finished. `output` is the result's text (see
    /// [`crate::output_text`]).
    pub fn on_tool_result(
        &mut self,
        limits: &Limits,
        tool: &str,
        arguments: &Value,
        failed: bool,
        output: &str,
    ) -> Vec<Signal> {
        self.calls += 1;
        let mut readings = vec![self.calls_reading(limits)];
        self.count_errors(limits, failed, &mut readings);
        if !is_bookkeeping(tool) {
            self.count_repeats(limits, tool, arguments, &mut readings);
        }
        let path = file_argument(arguments);
        match &path {
            Some(path) if is_edit(tool) => self.count_edit(limits, path, failed, &mut readings),
            Some(path) if is_read(tool) => self.count_read(limits, path, &mut readings),
            _ if is_check(tool) => {
                self.count_check(limits, arguments, failed, output, &mut readings)
            }
            _ => {}
        }
        let mut signals = self.crossed(readings);
        if tool == "update_todos" && limits.decision_points {
            signals.extend(self.dropped_plan(arguments));
            self.plan_files = plan_files(arguments);
        }
        if let Some(path) = path.filter(|_| is_edit(tool) && !failed && limits.decision_points) {
            signals.extend(self.outside_plan(&path));
        }
        signals
    }

    /// [`Self::on_tool_result`] for a call that may report doing more than its
    /// name says (see `ToolHint::FilesChanged` / `CheckRan`): `changed` and
    /// `check` are what its hints reported, counted as the edits and the check
    /// they are. An edit or check tool is counted by its name already, so its
    /// reports add nothing.
    #[allow(clippy::too_many_arguments)]
    pub fn on_reported_tool_result(
        &mut self,
        limits: &Limits,
        tool: &str,
        arguments: &Value,
        failed: bool,
        output: &str,
        changed: Option<&[&str]>,
        check: Option<(&str, bool)>,
    ) -> Vec<Signal> {
        if is_edit(tool) || is_check(tool) || (changed.is_none() && check.is_none()) {
            return self.on_tool_result(limits, tool, arguments, failed, output);
        }
        // Like an edit that worked and then a check: when its edits were kept,
        // only its check can fail, and that is counted with the check below.
        let changed = changed.unwrap_or_default();
        let kept = !changed.is_empty();
        let mut signals = self.on_tool_result(limits, tool, arguments, failed && !kept, output);
        signals.extend(self.on_reported_activity(limits, changed, check, output));
        signals
    }

    /// The files a combined call changed and the check it ran, counted after
    /// [`Self::on_tool_result`] already counted the call itself and its error.
    pub(crate) fn on_reported_activity(
        &mut self,
        limits: &Limits,
        changed: &[&str],
        check: Option<(&str, bool)>,
        output: &str,
    ) -> Vec<Signal> {
        let mut readings = Vec::new();
        for path in changed {
            let path = path.trim_start_matches("./");
            self.count_edit(limits, path, false, &mut readings);
        }
        if let Some((check, passed)) = check {
            let arguments = serde_json::json!({ "check": check });
            self.count_errors(limits, !passed, &mut readings);
            self.count_check(limits, &arguments, !passed, output, &mut readings);
        }
        let mut signals = self.crossed(readings);
        if limits.decision_points {
            for path in changed {
                signals.extend(self.outside_plan(path.trim_start_matches("./")));
            }
        }
        signals
    }

    /// The model proposed a final answer with this status line (lower-cased,
    /// empty when it had none). Every answer that is not done is reported.
    pub fn on_final_answer(&mut self, limits: &Limits, status: &str) -> Vec<Signal> {
        if !limits.decision_points || !status_not_done(status) {
            return Vec::new();
        }
        self.final_not_done += 1;
        vec![Signal {
            kind: SignalKind::FinalNotDone,
            key: "final_not_done".into(),
            value: self.final_not_done,
            level: Level::Advise,
            message: format!(
                "The run proposed a final answer with status `{}` after {} tool calls and {} edits.",
                status.trim(),
                self.calls,
                self.edits.values().sum::<u64>()
            ),
        }]
    }

    fn calls_reading(&self, limits: &Limits) -> Reading {
        let message = if limits.planner {
            format!("This planning step has made {} tool calls. You have read enough: write the plan now from what you know; the builder reads the details itself.", self.calls)
        } else {
            format!("This attempt has made {} tool calls. Finish the task with fewer, larger steps: read whole files once and make each change in one edit.", self.calls)
        };
        Reading {
            kind: SignalKind::ToolCalls,
            key: "calls".into(),
            value: self.calls,
            threshold: limits.tool_calls,
            message,
        }
    }

    fn count_errors(&mut self, limits: &Limits, failed: bool, readings: &mut Vec<Reading>) {
        if !failed {
            self.error_streak = 0;
            return;
        }
        self.error_streak += 1;
        readings.push(Reading {
            kind: SignalKind::ErrorStreak,
            key: "error_streak".into(),
            value: self.error_streak,
            threshold: limits.error_streak,
            message: format!("The last {} tool calls failed. Read the errors again and change the approach instead of retrying the same call.", self.error_streak),
        });
    }

    fn count_repeats(
        &mut self,
        limits: &Limits,
        tool: &str,
        arguments: &Value,
        readings: &mut Vec<Reading>,
    ) {
        let call = format!("{tool} {arguments}");
        if self.last_call.as_deref() == Some(call.as_str()) {
            self.repeated += 1;
        } else {
            self.last_call = Some(call);
            self.repeated = 1;
        }
        readings.push(Reading {
            kind: SignalKind::RepeatedCall,
            key: format!("repeated:{tool}"),
            value: self.repeated,
            threshold: limits.repeated_call,
            message: format!("You have made the same {tool} call {} times in a row with the same arguments; it will not answer differently. Use what it returned, or try something else.", self.repeated),
        });
    }

    fn count_edit(
        &mut self,
        limits: &Limits,
        path: &str,
        failed: bool,
        readings: &mut Vec<Reading>,
    ) {
        let count = bump(&mut self.edits, path);
        readings.push(Reading {
            kind: SignalKind::EditsOfOneFile,
            key: format!("edits:{path}"),
            value: count,
            threshold: limits.edits_of_one_file,
            message: format!("You have edited {path} {count} times. Read the whole file once, decide the complete new content, and write it with one write_file instead of many small edits."),
        });
        if failed {
            self.failed_edits += 1;
            readings.push(Reading {
                kind: SignalKind::FailedEdits,
                key: "failed_edits".into(),
                value: self.failed_edits,
                threshold: limits.failed_edits,
                message: format!("{} edits did not apply. Re-read the whole file before editing; for a file under a few hundred lines, write its complete content with write_file.", self.failed_edits),
            });
        } else {
            self.tokens_since_edit = 0;
        }
    }

    fn count_read(&mut self, limits: &Limits, path: &str, readings: &mut Vec<Reading>) {
        let count = bump(&mut self.reads, path);
        let message = if limits.planner {
            format!("You have read {path} {count} times. Use what you already read; the builder will read it again anyway.")
        } else {
            format!("You have read {path} {count} times. Read it whole once (no line range) and work from that copy.")
        };
        readings.push(Reading {
            kind: SignalKind::ReadsOfOneFile,
            key: format!("reads:{path}"),
            value: count,
            threshold: limits.reads_of_one_file,
            message,
        });
    }

    /// Counts failed checks that did not lower the error count. Each check
    /// (typecheck, a test file, the whole suite: told apart by the call's
    /// arguments) is compared only with itself, so a focused test's single
    /// failure never makes a typecheck's falling count look stuck. A passing
    /// check, or fewer errors than that check ever had, starts over; the
    /// first result of a check counts neither way.
    fn count_check(
        &mut self,
        limits: &Limits,
        arguments: &Value,
        failed: bool,
        output: &str,
        readings: &mut Vec<Reading>,
    ) {
        let check = arguments.to_string();
        if !failed {
            self.best_check_errors.remove(&check);
            self.check_failures.remove(&check);
            self.checks_without_progress = 0;
            return;
        }
        let failures = bump(&mut self.check_failures, &check);
        readings.push(Reading {
            kind: SignalKind::SameCheckFailed,
            key: format!("same_check:{check}"),
            value: failures,
            threshold: limits.same_check_failed,
            message: format!("The same check failed {failures} times since it last passed."),
        });
        match (
            error_count(output),
            self.best_check_errors.get(&check).copied(),
        ) {
            (Some(now), Some(best)) if now < best => {
                self.best_check_errors.insert(check, now);
                self.checks_without_progress = 0;
            }
            (Some(now), None) => {
                self.best_check_errors.insert(check, now);
            }
            _ => self.checks_without_progress += 1,
        }
        let count = self.checks_without_progress;
        readings.push(Reading {
            kind: SignalKind::ChecksWithoutProgress,
            key: "checks".into(),
            value: count,
            threshold: limits.checks_without_progress,
            message: format!("The last {count} checks failed without fewer errors. Stop patching symptoms: re-read the errors, find their common cause, and fix that; if the task is larger than one change, finish a smaller part that compiles and say what remains."),
        });
    }

    /// A note, once per file: the edit changed a file the plan does not name.
    fn outside_plan(&mut self, path: &str) -> Option<Signal> {
        if self.plan_files.is_empty() || plan_names(&self.plan_files, path) {
            return None;
        }
        let key = format!("outside_plan:{path}");
        if !self.given.insert(format!("{key}@note")) {
            return None;
        }
        Some(Signal {
            kind: SignalKind::EditOutsidePlan,
            key,
            value: 1,
            level: Level::Note,
            message: format!("You changed {path}, which no step of your plan names. If the work grew, add a step for it with update_todos, naming the file; otherwise keep to the plan's files."),
        })
    }

    fn dropped_plan(&mut self, arguments: &Value) -> Option<Signal> {
        let counts = TodoCounts::of(arguments)?;
        if !counts.dropped() || counts.cancelled <= self.todos_cancelled {
            return None;
        }
        self.todos_cancelled = counts.cancelled;
        Some(Signal {
            kind: SignalKind::TodosCancelled,
            key: "todos_cancelled".into(),
            value: counts.cancelled,
            level: Level::Advise,
            message: format!(
                "The run cancelled {} of its {} plan steps with {} completed, after {} tool calls and {} edits.",
                counts.cancelled,
                counts.total,
                counts.completed,
                self.calls,
                self.edits.values().sum::<u64>()
            ),
        })
    }

    /// The readings that reached a level not reported before, in order,
    /// each at the highest level it reached.
    fn crossed(&mut self, readings: Vec<Reading>) -> Vec<Signal> {
        readings
            .into_iter()
            .filter_map(|reading| {
                let level = [Level::Stop, Level::Advise, Level::Note]
                    .into_iter()
                    .find(|level| reading.value >= at(reading.threshold, *level))?;
                if !self
                    .given
                    .insert(format!("{}@{}", reading.key, level.as_str()))
                {
                    return None;
                }
                // A higher level covers the lower ones: they are not given later.
                for lower in [Level::Note, Level::Advise]
                    .into_iter()
                    .filter(|l| *l < level)
                {
                    self.given
                        .insert(format!("{}@{}", reading.key, lower.as_str()));
                }
                Some(Signal {
                    kind: reading.kind,
                    key: reading.key,
                    value: reading.value,
                    level,
                    message: reading.message,
                })
            })
            .collect()
    }
}

fn at(threshold: Threshold, level: Level) -> u64 {
    match level {
        Level::Note => threshold.note,
        Level::Advise => threshold.advise,
        Level::Stop => threshold.stop,
    }
}

fn bump(counts: &mut BTreeMap<String, u64>, key: &str) -> u64 {
    let count = counts.entry(key.to_owned()).or_default();
    *count += 1;
    *count
}
