//! What a model asked for, checked: the arguments of one `agent_wait` call.

use std::time::Duration;

use serde::Deserialize;

use super::until::Until;
use super::{
    DEFAULT_CHECK_INTERVAL, DEFAULT_CHECK_WAIT, MAX_CHECK_INTERVAL, MAX_CHECK_WAIT, MAX_TIMED_WAIT,
    MIN_CHECK_INTERVAL,
};

/// One wait, as the model asked for it.
#[derive(Debug, Clone)]
pub struct WaitRequest {
    /// What the model is waiting for, shown to the user.
    pub reason: String,
    pub kind: WaitKind,
}

#[derive(Debug, Clone)]
pub enum WaitKind {
    /// Wait this long, then answer.
    Timed { duration: Duration },
    /// Run `check` every `interval` until its condition holds, for at most `max`.
    Check {
        check: CheckSpec,
        interval: Duration,
        max: Duration,
    },
}

/// The command a wait runs to see whether it can stop.
#[derive(Debug, Clone)]
pub struct CheckSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub until: Until,
}

impl WaitRequest {
    /// The longest this wait may last, before the run's budget is applied.
    pub fn requested(&self) -> Duration {
        match &self.kind {
            WaitKind::Timed { duration } => *duration,
            WaitKind::Check { max, .. } => *max,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRequest {
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    seconds: Option<f64>,
    #[serde(default)]
    check: Option<RawCheck>,
    #[serde(default)]
    max_seconds: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCheck {
    program: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    until: Option<RawUntil>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawUntil {
    #[serde(default)]
    output_matches: Option<String>,
    #[serde(default)]
    output_not_matches: Option<String>,
    #[serde(default)]
    exit_code: Option<i64>,
}

/// Reads and checks the call's arguments; the error is a message for the model.
pub fn parse(arguments: &serde_json::Value) -> Result<WaitRequest, String> {
    let raw: RawRequest = serde_json::from_value(arguments.clone())
        .map_err(|error| format!("agent_wait arguments are not valid: {error}."))?;
    let reason = raw
        .reason
        .map(|reason| reason.trim().to_owned())
        .filter(|reason| !reason.is_empty())
        .ok_or("agent_wait needs a `reason`: what you are waiting for, in a few words.")?;
    let kind = match raw.check {
        None => {
            if raw.max_seconds.is_some() {
                return Err(
                    "`max_seconds` only applies with `check`; for a timed wait give `seconds`."
                        .into(),
                );
            }
            let seconds = raw
                .seconds
                .ok_or("agent_wait needs `seconds` (how long to wait), or a `check` to run.")?;
            WaitKind::Timed {
                duration: positive("seconds", seconds)?.min(MAX_TIMED_WAIT),
            }
        }
        Some(check) => WaitKind::Check {
            interval: raw
                .seconds
                .map(|seconds| positive("seconds", seconds))
                .transpose()?
                .unwrap_or(DEFAULT_CHECK_INTERVAL)
                .clamp(MIN_CHECK_INTERVAL, MAX_CHECK_INTERVAL),
            max: raw
                .max_seconds
                .map(|seconds| positive("max_seconds", seconds))
                .transpose()?
                .unwrap_or(DEFAULT_CHECK_WAIT)
                .min(MAX_CHECK_WAIT),
            check: check_spec(check)?,
        },
    };
    Ok(WaitRequest { reason, kind })
}

fn check_spec(raw: RawCheck) -> Result<CheckSpec, String> {
    let program = raw.program.trim().to_owned();
    if program.is_empty() {
        return Err("`check.program` is empty: name the program to run, such as `gh`.".into());
    }
    if program.contains(char::is_whitespace) && raw.args.is_empty() {
        return Err(format!(
            "`check.program` is `{program}`: give the program alone and its arguments in `check.args`."
        ));
    }
    let until = match raw.until {
        None => Until::Changes,
        Some(until) => Until::parse(
            until.output_matches,
            until.output_not_matches,
            until.exit_code,
        )?,
    };
    Ok(CheckSpec {
        program,
        args: raw.args,
        cwd: raw.cwd.filter(|cwd| !cwd.trim().is_empty()),
        until,
    })
}

fn positive(name: &str, seconds: f64) -> Result<Duration, String> {
    if seconds.is_finite() && seconds > 0.0 {
        Ok(Duration::from_secs_f64(seconds.min(24.0 * 60.0 * 60.0)))
    } else {
        Err(format!("`{name}` must be a number of seconds above 0."))
    }
}
