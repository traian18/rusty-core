//! What a model asked for, checked: the arguments of one `agent_wait` call.

use std::time::Duration;

use serde::Deserialize;

use super::outside;
use super::until::Until;
use super::{
    DEFAULT_CHECK_INTERVAL, DEFAULT_CHECK_WAIT, MAX_CHECK_INTERVAL, MAX_CHECK_WAIT,
    MIN_CHECK_INTERVAL,
};

/// One wait, as the model asked for it: run `check` every `interval` until
/// its condition holds, for at most `max` (before the run's budget is applied).
#[derive(Debug, Clone)]
pub struct WaitRequest {
    /// What the model is waiting for, shown to the user.
    pub reason: String,
    pub check: CheckSpec,
    pub interval: Duration,
    pub max: Duration,
}

/// The command a wait runs to see whether it can stop.
#[derive(Debug, Clone)]
pub struct CheckSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub until: Until,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRequest {
    #[serde(default)]
    waiting_for: Option<String>,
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

#[derive(Deserialize, Default)]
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
    outside::check_kind(raw.waiting_for.as_deref())?;
    let reason = raw
        .reason
        .map(|reason| reason.trim().to_owned())
        .filter(|reason| !reason.is_empty())
        .ok_or("agent_wait needs a `reason`: what you are waiting for, in a few words.")?;
    let check = raw.check.ok_or(
        "agent_wait needs a `check`: the command that tells whether it is done, such as `gh run view`. \
         It does not pause for a fixed time; when no command can tell, go on with your work or end your turn and say what is pending.",
    )?;
    Ok(WaitRequest {
        reason,
        check: check_spec(check)?,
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
    })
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
    outside::check_command(&program, &raw.args)?;
    let until = raw.until.unwrap_or_default();
    let until = Until::parse(
        until.output_matches,
        until.output_not_matches,
        until.exit_code,
    )?;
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
