//! Running a wait's check through the session's own command tool, and
//! reading what it printed.

use std::sync::Arc;
use std::sync::OnceLock;

use async_trait::async_trait;
use regex::Regex;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use rusty_tool_api::{ToolError, ToolExecutor, ToolInput, ToolResult};

use super::request::CheckSpec;
use super::{APPROVAL_KEY_PREFIX, CHECK_TIMEOUT};
use crate::scheduler::Scheduler;

/// What one check came to.
#[derive(Debug, Clone, PartialEq)]
pub enum CheckRun {
    /// The command ran; `output` is what it printed, without the host's own
    /// trailer lines. A non-zero exit code is data, not a failure.
    Ran {
        output: String,
        exit_code: Option<i64>,
    },
    /// It cannot run: the user denied it, the session may not run commands,
    /// or it did not start. The wait ends.
    Refused(String),
    /// It timed out or errored; the wait ends after a few of these in a row.
    Failed(String),
    /// The run was cancelled while it ran.
    Cancelled,
}

/// Runs a wait's check; the wait loop asks it each time.
#[async_trait]
pub trait Checker: Send {
    async fn check(&mut self, cancel: &CancellationToken) -> CheckRun;
    /// The command line, for the result.
    fn command_line(&self) -> String;
}

/// The session tools a check can run through, in the order they are tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CheckTool {
    /// The IDE's approval-gated command tool.
    RunCommand,
    /// rusty-core's own process tool.
    ShellExec,
}

impl CheckTool {
    pub(crate) const ALL: [Self; 2] = [Self::RunCommand, Self::ShellExec];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::RunCommand => "run_command",
            Self::ShellExec => "shell.exec",
        }
    }

    /// The tool's arguments for `check`, marked as belonging to wait `call_id`.
    pub(super) fn arguments(self, check: &CheckSpec, call_id: &str) -> Value {
        let mut arguments = match self {
            Self::RunCommand => json!({
                "program": check.program,
                "args": check.args,
                "timeoutMs": CHECK_TIMEOUT.as_millis() as u64,
                // The condition reads the exact output, never a condensed one.
                "raw": true,
            }),
            Self::ShellExec => json!({
                "command": check.program,
                "args": check.args,
                "timeout_secs": CHECK_TIMEOUT.as_secs(),
            }),
        };
        if let Some(cwd) = &check.cwd {
            arguments["cwd"] = json!(cwd);
        }
        arguments["approval_key"] = json!(format!("{APPROVAL_KEY_PREFIX}{call_id}"));
        arguments
    }
}

/// A [`Checker`] that calls a registered command tool, the way any tool call
/// runs: under the scheduler's permits, with the wait's call id visible to
/// the executor, and within the executor's own time limit.
pub(crate) struct ToolChecker {
    tool: CheckTool,
    executor: Arc<dyn ToolExecutor>,
    arguments: Value,
    line: String,
    scheduler: Arc<Scheduler>,
    call_id: String,
    session_id: String,
}

impl ToolChecker {
    pub(crate) fn new(
        tool: CheckTool,
        executor: Arc<dyn ToolExecutor>,
        check: &CheckSpec,
        scheduler: Arc<Scheduler>,
        call_id: String,
        session_id: String,
    ) -> Self {
        Self {
            tool,
            executor,
            arguments: tool.arguments(check, &call_id),
            line: std::iter::once(check.program.as_str())
                .chain(check.args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" "),
            scheduler,
            call_id,
            session_id,
        }
    }
}

#[async_trait]
impl Checker for ToolChecker {
    async fn check(&mut self, cancel: &CancellationToken) -> CheckRun {
        let Some(_permit) = self.scheduler.acquire_tool_permit_cancellable(cancel).await else {
            return CheckRun::Cancelled;
        };
        let _process = match self.tool {
            CheckTool::ShellExec => match self
                .scheduler
                .acquire_process_permit_cancellable(cancel)
                .await
            {
                Some(permit) => Some(permit),
                None => return CheckRun::Cancelled,
            },
            CheckTool::RunCommand => None,
        };
        let token = cancel.child_token();
        let execution = rusty_tool_api::with_tool_call(
            self.call_id.clone(),
            self.session_id.clone(),
            self.executor.execute(
                ToolInput {
                    arguments: self.arguments.clone(),
                },
                token.clone(),
            ),
        );
        let limit = self.executor.call_timeout(&self.arguments, CHECK_TIMEOUT);
        let outcome = tokio::select! {
            outcome = async {
                match limit {
                    Some(limit) => tokio::time::timeout(limit, execution).await.unwrap_or(Err(ToolError::Timeout)),
                    None => execution.await,
                }
            } => outcome,
            _ = cancel.cancelled() => return CheckRun::Cancelled,
        };
        if matches!(outcome, Err(ToolError::Timeout)) {
            token.cancel();
        }
        read_outcome(outcome)
    }

    fn command_line(&self) -> String {
        self.line.clone()
    }
}

/// What a command tool's result says about the check.
pub(crate) fn read_outcome(outcome: Result<ToolResult, ToolError>) -> CheckRun {
    let result = match outcome {
        Ok(result) => result,
        Err(ToolError::PermissionDenied) => {
            return CheckRun::Refused("the command was not allowed".into())
        }
        Err(ToolError::Timeout) => {
            return CheckRun::Failed(format!(
                "the command did not finish within {} seconds",
                CHECK_TIMEOUT.as_secs()
            ))
        }
        Err(error) => return CheckRun::Failed(format!("the command failed ({error:?})")),
    };
    match result.output {
        Value::String(text) => read_text(&text, result.is_error),
        Value::Object(fields) if fields.contains_key("exit_code") => {
            let stream = |name: &str| {
                fields
                    .get(name)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let (stdout, stderr) = (stream("stdout"), stream("stderr"));
            CheckRun::Ran {
                output: if stderr.trim().is_empty() {
                    stdout
                } else {
                    format!("{stdout}{stderr}")
                },
                exit_code: fields.get("exit_code").and_then(Value::as_i64),
            }
        }
        Value::Object(fields) => {
            let text = match fields.get("error") {
                Some(Value::String(error)) => error.clone(),
                Some(other) => other.to_string(),
                None => Value::Object(fields).to_string(),
            };
            read_text(&text, true)
        }
        other => CheckRun::Ran {
            output: other.to_string(),
            exit_code: None,
        },
    }
}

/// A command tool's text result: output, then `(command exited with code N)`
/// and perhaps a few notes of the host's own.
fn read_text(text: &str, is_error: bool) -> CheckRun {
    static TRAILER: OnceLock<Regex> = OnceLock::new();
    let trailer = TRAILER.get_or_init(|| {
        Regex::new(r"(?m)^\(command (?:exited with code (-?\d+)|exited with no status|timed out|cancelled)[^)\n]*\)").expect("valid trailer pattern")
    });
    let found = trailer.captures_iter(text).last();
    match found {
        Some(captures) if !is_error => {
            let whole = captures.get(0).expect("whole match");
            CheckRun::Ran {
                output: text[..whole.start()].to_owned(),
                exit_code: captures.get(1).and_then(|code| code.as_str().parse().ok()),
            }
        }
        Some(captures) if captures.get(1).is_some() => {
            let whole = captures.get(0).expect("whole match");
            CheckRun::Ran {
                output: text[..whole.start()].to_owned(),
                exit_code: captures.get(1).and_then(|code| code.as_str().parse().ok()),
            }
        }
        Some(_) => {
            CheckRun::Failed("the command timed out or was stopped before it finished".into())
        }
        None if !is_error => CheckRun::Ran {
            output: text.to_owned(),
            exit_code: None,
        },
        None => {
            let lower = text.to_lowercase();
            let first = text
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("the command failed")
                .trim()
                .to_owned();
            if lower.contains("denied")
                || lower.contains("not run")
                || lower.contains("not allowed")
                || lower.contains("failed to start")
            {
                CheckRun::Refused(first)
            } else {
                CheckRun::Failed(first)
            }
        }
    }
}
