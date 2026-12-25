//! The wait itself: check, sleep, check … until the condition holds, it is
//! time, someone wakes it, or the run is cancelled.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::check::{CheckRun, Checker};
use super::hub::{self, WakeReason};
use super::request::WaitRequest;
use super::{MAX_CHECK_FAILURES, RUN_BUDGET};
use crate::locks::MutexExt;

/// How much waiting a run has left. One per agent; it starts over when the
/// agent's run changes.
#[derive(Clone, Default)]
pub struct Budget(Arc<Mutex<BudgetState>>);

#[derive(Default)]
struct BudgetState {
    run: Option<String>,
    used: Duration,
}

impl Budget {
    /// What run `run` may still wait.
    pub fn remaining(&self, run: &str) -> Duration {
        let mut state = self.0.lock_or_recover();
        if state.run.as_deref() != Some(run) {
            state.run = Some(run.to_owned());
            state.used = Duration::ZERO;
        }
        RUN_BUDGET.saturating_sub(state.used)
    }

    fn spend(&self, run: &str, waited: Duration) {
        let mut state = self.0.lock_or_recover();
        if state.run.as_deref() == Some(run) {
            state.used += waited;
        }
    }
}

/// Why a wait ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Ended {
    /// The check's condition never held in time.
    TimeUp,
    /// The check's condition held.
    ConditionMet,
    /// Something happened the model should know about.
    Woken(String),
    /// The check cannot run.
    CheckRefused(String),
    /// The check kept failing.
    CheckFailed(String),
    /// The run was cancelled.
    Cancelled,
    /// The run has no waiting time left.
    BudgetUsed,
}

/// What a wait came to, for the result the model reads.
#[derive(Debug, Clone)]
pub struct WaitOutcome {
    pub reason: String,
    pub ended: Ended,
    pub waited: Duration,
    /// The longest it could have lasted.
    pub limit: Duration,
    /// The run's budget made `limit` shorter than asked.
    pub shortened: bool,
    pub budget_left: Duration,
    pub checks: u32,
    /// The last check that ran.
    pub last: Option<CheckRun>,
    /// The check's command line and condition.
    pub command: String,
    pub until: String,
}

/// One wait, as the tool call `call_id` of agent `owner` in run `run_key`:
/// checks at once, so waiting for something already done costs nothing.
pub async fn run(
    request: WaitRequest,
    call_id: String,
    owner: String,
    run_key: &str,
    budget: &Budget,
    mut checker: Box<dyn Checker>,
    cancel: CancellationToken,
) -> WaitOutcome {
    let remaining = budget.remaining(run_key);
    let limit = request.max.min(remaining);
    let until = &request.check.until;
    let mut outcome = WaitOutcome {
        reason: request.reason.clone(),
        ended: Ended::TimeUp,
        waited: Duration::ZERO,
        limit,
        shortened: limit < request.max,
        budget_left: remaining,
        checks: 0,
        last: None,
        command: checker.command_line(),
        until: until.describe(),
    };
    if limit.is_zero() {
        outcome.ended = Ended::BudgetUsed;
        return outcome;
    }

    let mut registration = hub::register(call_id, owner);
    let started = Instant::now();
    let deadline = started + limit;
    let mut failures = 0;
    outcome.ended = loop {
        let ran = checker.check(&cancel).await;
        outcome.checks += 1;
        let stop = match &ran {
            CheckRun::Cancelled => Some(Ended::Cancelled),
            CheckRun::Refused(why) => Some(Ended::CheckRefused(why.clone())),
            CheckRun::Ran { output, exit_code } if until.met(output, *exit_code) => {
                Some(Ended::ConditionMet)
            }
            CheckRun::Ran { exit_code, .. } if !until.is_failure(*exit_code) => {
                failures = 0;
                None
            }
            CheckRun::Ran { exit_code, .. } => {
                failures += 1;
                (failures >= MAX_CHECK_FAILURES).then(|| {
                    Ended::CheckFailed(format!(
                        "it exited with code {}",
                        exit_code.unwrap_or_default()
                    ))
                })
            }
            CheckRun::Failed(why) => {
                failures += 1;
                (failures >= MAX_CHECK_FAILURES).then(|| Ended::CheckFailed(why.clone()))
            }
        };
        outcome.last = Some(ran);
        if let Some(ended) = stop {
            break ended;
        }
        let now = Instant::now();
        if now >= deadline {
            break Ended::TimeUp;
        }
        let next = (now + request.interval).min(deadline);
        tokio::select! {
            _ = tokio::time::sleep_until(next) => {}
            Some(wake) = registration.wakes.recv() => match wake {
                WakeReason::CheckNow => {}
                WakeReason::Event(event) => break Ended::Woken(event),
            },
            _ = cancel.cancelled() => break Ended::Cancelled,
        }
    };
    outcome.waited = started.elapsed();
    budget.spend(run_key, outcome.waited);
    outcome.budget_left = remaining.saturating_sub(outcome.waited);
    outcome
}
