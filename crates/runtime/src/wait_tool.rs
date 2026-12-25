//! `agent_wait`: lets a model pause while work on another system runs (a CI
//! run, a deployment, a release) instead of ending its turn with "still in
//! progress".
//!
//! A wait holds the model still, so it lasts only while a command says the
//! work is still running: Rusty runs `check` at once and then every `seconds`,
//! and answers as soon as `until` holds. There is no pause for a fixed time,
//! and a check that only looks at this machine is refused (`outside`). The
//! command goes through the session's own command tool (`run_command` where
//! the host offers it, else `shell.exec`), so the host's approval and risk
//! rules apply; Core adds an `approval_key` naming this wait so a host can ask
//! once for all of its checks. A session without a command tool is not offered
//! `agent_wait` at all.
//!
//! Like `agent_spawn`, the runner intercepts calls by name before any
//! registry lookup ([`crate::agent_runner`]): a wait must not hold one of the
//! scheduler's tool-execution permits for half an hour, and it needs to hear
//! the user's messages. A wait ends early when the user sends a message, when
//! the host wakes it ([`wake`], e.g. a "Check now" button or a background job
//! finishing), or when the run is cancelled. Each run has a waiting budget
//! ([`RUN_BUDGET`]) so a model cannot wait forever.
//!
//! Entry points: [`register`] (adds the tool to a session's registry),
//! [`wake`] (for hosts), and the runner-facing [`run`]. Everything else is
//! private to this module.

mod check;
mod descriptor;
mod hub;
mod outside;
mod report;
mod request;
mod run;
mod until;

#[cfg(test)]
mod tests;

use std::time::Duration;

pub use check::{CheckRun, Checker};
pub(crate) use check::{CheckTool, ToolChecker};
pub use descriptor::{register, wait_tool_descriptor};
pub use hub::{is_waiting, wake, wake_owner, WakeReason};
pub use report::result;
pub use request::{parse, CheckSpec, WaitRequest};
pub use run::{run, Budget, Ended, WaitOutcome};
pub use until::Until;

/// The name a model calls the tool by.
pub const AGENT_WAIT_TOOL_NAME: &str = "agent_wait";

/// The longest one wait may last.
pub const MAX_CHECK_WAIT: Duration = Duration::from_secs(60 * 60);
/// How long a wait lasts when `max_seconds` is not given.
pub const DEFAULT_CHECK_WAIT: Duration = Duration::from_secs(30 * 60);
/// How often a check runs when `seconds` is not given.
pub const DEFAULT_CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// Checks never run more often than this, so a wait cannot hammer a service.
pub const MIN_CHECK_INTERVAL: Duration = Duration::from_secs(10);
/// Checks never run less often than this.
pub const MAX_CHECK_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// How long one check command may run.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// Checks that fail (time out, error, exit non-zero) this many times in a row end the wait.
pub const MAX_CHECK_FAILURES: u32 = 3;
/// How long one run may spend waiting in all.
pub const RUN_BUDGET: Duration = Duration::from_secs(2 * 60 * 60);

/// The `approval_key` prefix Core puts on the arguments of every check it
/// runs: `agent_wait:<call id>`. A host may approve the first check of a wait
/// for all of them, and a watchdog may leave them out of its counts.
pub const APPROVAL_KEY_PREFIX: &str = "agent_wait:";

/// Whether a tool call's arguments mark it as one of a wait's checks.
pub fn is_wait_check(arguments: &serde_json::Value) -> bool {
    arguments
        .get("approval_key")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|key| key.starts_with(APPROVAL_KEY_PREFIX))
}
