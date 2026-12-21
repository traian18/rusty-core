use std::collections::VecDeque;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use rusty_tool_api::{ToolError, ToolResult};

use super::check::{read_outcome, CheckRun, CheckTool, Checker};
use super::request::{parse, WaitKind, WaitRequest};
use super::run::{run, Budget, Ended, WaitOutcome};
use super::*;

// ---- requests ----

#[test]
fn a_timed_wait_needs_a_reason_and_seconds() {
    let request = parse(&json!({ "reason": "CI", "seconds": 90 })).unwrap();
    assert!(
        matches!(request.kind, WaitKind::Timed { duration } if duration == Duration::from_secs(90))
    );
    assert!(parse(&json!({ "seconds": 90 }))
        .unwrap_err()
        .contains("reason"));
    assert!(parse(&json!({ "reason": "  ", "seconds": 90 }))
        .unwrap_err()
        .contains("reason"));
    assert!(parse(&json!({ "reason": "CI" }))
        .unwrap_err()
        .contains("seconds"));
    assert!(parse(&json!({ "reason": "CI", "seconds": 0 })).is_err());
    assert!(parse(&json!({ "reason": "CI", "seconds": 90, "max_seconds": 60 })).is_err());
    assert!(parse(&json!({ "reason": "CI", "seconds": 90, "minutes": 1 })).is_err());
}

#[test]
fn a_timed_wait_is_capped() {
    let request = parse(&json!({ "reason": "CI", "seconds": 99_999 })).unwrap();
    assert_eq!(request.requested(), MAX_TIMED_WAIT);
}

#[test]
fn a_check_gets_defaults_and_its_interval_is_kept_in_bounds() {
    let request =
        parse(&json!({ "reason": "CI", "check": { "program": "gh", "args": ["run", "list"] } }))
            .unwrap();
    let WaitKind::Check {
        interval,
        max,
        check,
    } = request.kind
    else {
        panic!("not a check")
    };
    assert_eq!(interval, DEFAULT_CHECK_INTERVAL);
    assert_eq!(max, DEFAULT_CHECK_WAIT);
    assert_eq!(check.program, "gh");
    assert!(matches!(check.until, Until::Changes));

    let fast = parse(&json!({ "reason": "CI", "seconds": 1, "max_seconds": 99_999, "check": { "program": "gh" } })).unwrap();
    let WaitKind::Check { interval, max, .. } = fast.kind else {
        panic!("not a check")
    };
    assert_eq!(interval, MIN_CHECK_INTERVAL);
    assert_eq!(max, MAX_CHECK_WAIT);
}

#[test]
fn a_check_is_refused_when_it_is_malformed() {
    let check = |value: serde_json::Value| parse(&json!({ "reason": "CI", "check": value }));
    assert!(check(json!({ "program": "" }))
        .unwrap_err()
        .contains("empty"));
    assert!(check(json!({ "program": "gh run list" }))
        .unwrap_err()
        .contains("check.args"));
    assert!(
        check(json!({ "program": "gh", "until": { "output_matches": "a", "exit_code": 0 } }))
            .unwrap_err()
            .contains("one of")
    );
    assert!(
        check(json!({ "program": "gh", "until": { "output_matches": "(" } }))
            .unwrap_err()
            .contains("regular expression")
    );
}

// ---- conditions ----

#[test]
fn conditions_read_the_output_without_its_trailing_newline() {
    let not_running = Until::parse(None, Some("^(queued|in_progress)$".into()), None).unwrap();
    assert!(!not_running.met("in_progress\n", Some(0), None));
    assert!(not_running.met("completed\n", Some(0), None));

    let done = Until::parse(Some("success".into()), None, None).unwrap();
    assert!(done.met("conclusion: success", None, None));

    let exit = Until::parse(None, None, Some(0)).unwrap();
    assert!(exit.met("", Some(0), None));
    assert!(!exit.met("", Some(1), None));
    assert!(!exit.met("", None, None));

    let changes = Until::parse(None, None, None).unwrap();
    assert!(!changes.met("a\n", None, Some("a")));
    assert!(changes.met("b", None, Some("a")));
}

// ---- reading a command tool's result ----

fn tool_result(output: serde_json::Value, is_error: bool) -> Result<ToolResult, ToolError> {
    Ok(ToolResult {
        call_id: "x".into(),
        output,
        is_error,
        hints: Vec::new(),
    })
}

#[test]
fn run_command_text_gives_the_output_and_exit_code() {
    let ran = read_outcome(tool_result(
        json!("in_progress\n(command exited with code 0)\nFull output: /tmp/x.log"),
        false,
    ));
    assert_eq!(
        ran,
        CheckRun::Ran {
            output: "in_progress\n".into(),
            exit_code: Some(0)
        }
    );
    let failed = read_outcome(tool_result(
        json!("no runs\n(command exited with code 1)"),
        false,
    ));
    assert_eq!(
        failed,
        CheckRun::Ran {
            output: "no runs\n".into(),
            exit_code: Some(1)
        }
    );
}

#[test]
fn a_denied_command_ends_the_wait_and_a_timeout_counts_as_a_failure() {
    assert!(matches!(
        read_outcome(tool_result(
            json!({ "error": "Command denied by the user." }),
            true
        )),
        CheckRun::Refused(_)
    ));
    assert!(matches!(
        read_outcome(tool_result(
            json!({ "error": "partial\n(command timed out)\nStopped after 2m" }),
            true
        )),
        CheckRun::Failed(_)
    ));
    assert!(matches!(
        read_outcome(Err(ToolError::Timeout)),
        CheckRun::Failed(_)
    ));
    assert!(matches!(
        read_outcome(Err(ToolError::PermissionDenied)),
        CheckRun::Refused(_)
    ));
}

#[test]
fn shell_exec_output_is_data_even_when_it_exits_non_zero() {
    let ran = read_outcome(tool_result(
        json!({ "stdout": "queued\n", "stderr": "", "exit_code": 3 }),
        true,
    ));
    assert_eq!(
        ran,
        CheckRun::Ran {
            output: "queued\n".into(),
            exit_code: Some(3)
        }
    );
}

#[test]
fn checks_are_marked_as_the_wait_s_own() {
    let request = parse(&json!({ "reason": "CI", "check": { "program": "gh", "args": ["run", "list"], "cwd": "rusty-ide" } })).unwrap();
    let WaitKind::Check { check, .. } = request.kind else {
        panic!("not a check")
    };
    let command = CheckTool::RunCommand.arguments(&check, "call-1");
    assert_eq!(command["program"], "gh");
    assert_eq!(command["args"], json!(["run", "list"]));
    assert_eq!(command["cwd"], "rusty-ide");
    assert_eq!(command["raw"], true);
    assert_eq!(command["approval_key"], "agent_wait:call-1");
    assert!(is_wait_check(&command));
    let shell = CheckTool::ShellExec.arguments(&check, "call-1");
    assert_eq!(shell["command"], "gh");
    assert!(is_wait_check(&shell));
    assert!(!is_wait_check(&json!({ "program": "gh" })));
    assert!(!is_wait_check(&json!({ "approval_key": "other" })));
}

// ---- the wait ----

/// Answers checks from a script, repeating the last answer.
struct Scripted {
    answers: VecDeque<CheckRun>,
    asked: std::sync::Arc<std::sync::Mutex<Vec<tokio::time::Instant>>>,
}

impl Scripted {
    fn new(answers: Vec<CheckRun>) -> Self {
        Self {
            answers: answers.into(),
            asked: Default::default(),
        }
    }
}

#[async_trait]
impl Checker for Scripted {
    async fn check(&mut self, _cancel: &CancellationToken) -> CheckRun {
        self.asked.lock().unwrap().push(tokio::time::Instant::now());
        if self.answers.len() > 1 {
            self.answers.pop_front().unwrap()
        } else {
            self.answers.front().cloned().unwrap()
        }
    }

    fn command_line(&self) -> String {
        "gh run list".into()
    }
}

fn ran(output: &str) -> CheckRun {
    CheckRun::Ran {
        output: output.into(),
        exit_code: Some(0),
    }
}

fn timed(seconds: u64) -> WaitRequest {
    parse(&json!({ "reason": "CI run", "seconds": seconds })).unwrap()
}

fn until_done(seconds: u64, max_seconds: u64) -> WaitRequest {
    parse(&json!({
        "reason": "CI run",
        "seconds": seconds,
        "max_seconds": max_seconds,
        "check": { "program": "gh", "until": { "output_not_matches": "queued|in_progress" } }
    }))
    .unwrap()
}

async fn wait(request: WaitRequest, name: &str, checker: Option<Box<dyn Checker>>) -> WaitOutcome {
    run(
        request,
        format!("call-{name}"),
        format!("agent-{name}"),
        "run",
        &Budget::default(),
        checker,
        CancellationToken::new(),
    )
    .await
}

/// Starts a wait as call `call-<name>` of agent `agent-<name>`.
fn spawn_wait(
    request: WaitRequest,
    name: &str,
    checker: Option<Box<dyn Checker>>,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<WaitOutcome> {
    let (call, owner) = (format!("call-{name}"), format!("agent-{name}"));
    tokio::spawn(async move {
        run(
            request,
            call,
            owner,
            "run",
            &Budget::default(),
            checker,
            cancel,
        )
        .await
    })
}

#[tokio::test(start_paused = true)]
async fn a_timed_wait_ends_when_its_time_is_up() {
    let outcome = wait(timed(90), "timed", None).await;
    assert_eq!(outcome.ended, Ended::TimeUp);
    assert_eq!(outcome.waited, Duration::from_secs(90));
    let (text, is_error) = report::result(&outcome);
    assert!(!is_error);
    assert!(text.as_str().unwrap().contains("Waited 1m 30s for: CI run"));
}

#[tokio::test(start_paused = true)]
async fn a_message_wakes_the_wait_of_that_agent_only() {
    let waiting = spawn_wait(timed(600), "msg", None, CancellationToken::new());
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert_eq!(
        wake_owner("agent-someone-else", WakeReason::Event("x".into())),
        0
    );
    assert_eq!(
        wake_owner(
            "agent-msg",
            WakeReason::Event("the user sent you a message".into())
        ),
        1
    );
    let outcome = waiting.await.unwrap();
    assert_eq!(
        outcome.ended,
        Ended::Woken("the user sent you a message".into())
    );
    assert_eq!(outcome.waited, Duration::from_secs(30));
    assert!(
        !wake("call-msg", WakeReason::CheckNow),
        "a finished wait leaves the hub"
    );
}

#[tokio::test(start_paused = true)]
async fn check_now_ends_a_timed_wait() {
    let waiting = spawn_wait(timed(600), "now", None, CancellationToken::new());
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(wake("call-now", WakeReason::CheckNow));
    let outcome = waiting.await.unwrap();
    assert_eq!(outcome.ended, Ended::CheckNow);
    assert!(report::result(&outcome)
        .0
        .as_str()
        .unwrap()
        .contains("check now"));
}

#[tokio::test(start_paused = true)]
async fn cancelling_the_run_ends_the_wait() {
    let cancel = CancellationToken::new();
    let waiting = spawn_wait(timed(600), "cancel", None, cancel.clone());
    tokio::time::sleep(Duration::from_secs(5)).await;
    cancel.cancel();
    assert_eq!(waiting.await.unwrap().ended, Ended::Cancelled);
}

#[tokio::test(start_paused = true)]
async fn a_check_runs_at_once_then_every_interval_until_its_condition_holds() {
    let checker = Scripted::new(vec![
        ran("in_progress"),
        ran("queued\n"),
        ran("completed\n"),
    ]);
    let asked = checker.asked.clone();
    let started = tokio::time::Instant::now();
    let outcome = wait(until_done(60, 3600), "until", Some(Box::new(checker))).await;
    assert_eq!(outcome.ended, Ended::ConditionMet);
    assert_eq!(outcome.checks, 3);
    assert_eq!(outcome.waited, Duration::from_secs(120));
    let times: Vec<_> = asked
        .lock()
        .unwrap()
        .iter()
        .map(|at| *at - started)
        .collect();
    assert_eq!(
        times,
        [
            Duration::ZERO,
            Duration::from_secs(60),
            Duration::from_secs(120)
        ]
    );
    let text = report::result(&outcome).0;
    let text = text.as_str().unwrap();
    assert!(
        text.contains("Done waiting after 2m and 3 checks of `gh run list`"),
        "{text}"
    );
    assert!(text.contains("completed"), "{text}");
}

#[tokio::test(start_paused = true)]
async fn a_check_whose_condition_never_holds_ends_at_max_seconds_after_a_last_check() {
    let checker = Scripted::new(vec![ran("in_progress")]);
    let outcome = wait(until_done(60, 150), "never", Some(Box::new(checker))).await;
    assert_eq!(outcome.ended, Ended::TimeUp);
    assert_eq!(outcome.waited, Duration::from_secs(150));
    assert_eq!(outcome.checks, 4, "at 0, 60, 120 and the deadline");
    let text = report::result(&outcome).0;
    assert!(text.as_str().unwrap().contains("Still waiting"));
}

#[tokio::test(start_paused = true)]
async fn check_now_runs_the_check_early_and_keeps_waiting() {
    let checker = Scripted::new(vec![
        ran("in_progress"),
        ran("in_progress"),
        ran("completed"),
    ]);
    let waiting = spawn_wait(
        until_done(300, 3600),
        "early",
        Some(Box::new(checker)),
        CancellationToken::new(),
    );
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(wake("call-early", WakeReason::CheckNow));
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(wake("call-early", WakeReason::CheckNow));
    let outcome = waiting.await.unwrap();
    assert_eq!(outcome.ended, Ended::ConditionMet);
    assert_eq!(outcome.waited, Duration::from_secs(20));
}

#[tokio::test(start_paused = true)]
async fn a_refused_check_ends_the_wait_at_once() {
    let checker = Scripted::new(vec![CheckRun::Refused(
        "Command denied by the user.".into(),
    )]);
    let outcome = wait(until_done(60, 3600), "refused", Some(Box::new(checker))).await;
    assert_eq!(
        outcome.ended,
        Ended::CheckRefused("Command denied by the user.".into())
    );
    assert_eq!(outcome.checks, 1);
    assert!(report::result(&outcome).1, "an error result");
}

#[tokio::test(start_paused = true)]
async fn failures_end_the_wait_only_when_they_come_in_a_row() {
    let failed = || CheckRun::Failed("timed out".into());
    let checker = Scripted::new(vec![
        failed(),
        failed(),
        ran("in_progress"),
        failed(),
        failed(),
        failed(),
    ]);
    let outcome = wait(until_done(10, 3600), "failures", Some(Box::new(checker))).await;
    assert_eq!(outcome.ended, Ended::CheckFailed("timed out".into()));
    assert_eq!(outcome.checks, 6);
    assert!(report::result(&outcome).1);
}

#[tokio::test(start_paused = true)]
async fn a_check_without_a_command_tool_is_refused() {
    let outcome = wait(until_done(60, 3600), "no-tool", None).await;
    assert!(matches!(outcome.ended, Ended::CheckRefused(_)));
}

#[tokio::test(start_paused = true)]
async fn a_run_s_waits_share_its_budget_and_a_new_run_starts_over() {
    let budget = Budget::default();
    let long = |seconds| timed(seconds);
    let mut waited = Duration::ZERO;
    while waited < RUN_BUDGET {
        let outcome = run(
            long(1800),
            "call-budget".into(),
            "agent-budget".into(),
            "run-1",
            &budget,
            None,
            CancellationToken::new(),
        )
        .await;
        waited += outcome.waited;
    }
    let refused = run(
        long(60),
        "call-budget".into(),
        "agent-budget".into(),
        "run-1",
        &budget,
        None,
        CancellationToken::new(),
    )
    .await;
    assert_eq!(refused.ended, Ended::BudgetUsed);
    assert_eq!(refused.waited, Duration::ZERO);
    let (text, is_error) = report::result(&refused);
    assert!(is_error);
    assert!(text.as_str().unwrap().contains("Do not wait again"));
    assert_eq!(budget.remaining("run-2"), RUN_BUDGET);
}

#[tokio::test(start_paused = true)]
async fn a_wait_longer_than_the_budget_left_is_shortened_and_says_so() {
    let budget = Budget::default();
    for _ in 0..3 {
        run(
            timed(1800),
            "call-short".into(),
            "agent-short".into(),
            "run",
            &budget,
            None,
            CancellationToken::new(),
        )
        .await;
    }
    let outcome = run(
        timed(1800),
        "call-short".into(),
        "agent-short".into(),
        "run",
        &budget,
        None,
        CancellationToken::new(),
    )
    .await;
    assert!(!outcome.shortened, "exactly the 30 minutes left");
    let outcome = run(
        timed(60),
        "call-short".into(),
        "agent-short".into(),
        "run-new",
        &budget,
        None,
        CancellationToken::new(),
    )
    .await;
    assert!(!outcome.shortened);
    let budget = Budget::default();
    for _ in 0..3 {
        run(
            timed(1800),
            "call-short".into(),
            "agent-short".into(),
            "run",
            &budget,
            None,
            CancellationToken::new(),
        )
        .await;
    }
    run(
        timed(1200),
        "call-short".into(),
        "agent-short".into(),
        "run",
        &budget,
        None,
        CancellationToken::new(),
    )
    .await;
    let outcome = run(
        timed(1800),
        "call-short".into(),
        "agent-short".into(),
        "run",
        &budget,
        None,
        CancellationToken::new(),
    )
    .await;
    assert!(outcome.shortened);
    assert_eq!(outcome.waited, Duration::from_secs(600));
    assert!(report::result(&outcome)
        .0
        .as_str()
        .unwrap()
        .contains("cut to 10m"));
}

#[test]
fn durations_read_naturally() {
    assert_eq!(report::duration(Duration::from_secs(45)), "45s");
    assert_eq!(report::duration(Duration::from_secs(120)), "2m");
    assert_eq!(report::duration(Duration::from_secs(150)), "2m 30s");
    assert_eq!(report::duration(Duration::from_secs(3900)), "1h 5m");
    assert_eq!(report::duration(Duration::from_secs(7200)), "2h");
}

#[test]
fn the_descriptor_is_named_for_the_runner_and_registers_once() {
    let descriptor = wait_tool_descriptor();
    assert_eq!(descriptor.id.as_str(), AGENT_WAIT_TOOL_NAME);
    assert_eq!(descriptor.input_schema["required"], json!(["reason"]));
    let registry = rusty_tool_api::SimpleToolRegistry::new();
    assert!(register(&registry).is_some());
    assert!(register(&registry).is_none(), "already there");
}
