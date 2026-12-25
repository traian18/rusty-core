use std::collections::VecDeque;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use rusty_tool_api::{ToolError, ToolRegistry, ToolResult};

use super::check::{read_outcome, CheckRun, CheckTool, Checker};
use super::request::{parse, WaitRequest};
use super::run::{run, Budget, Ended, WaitOutcome};
use super::*;

// ---- requests ----

/// A valid call for `program` and `args`, waiting for a CI run.
fn asking(program: &str, args: &[&str]) -> serde_json::Value {
    json!({
        "waiting_for": "ci_run",
        "reason": "CI run",
        "check": { "program": program, "args": args, "until": { "output_matches": "completed" } }
    })
}

#[test]
fn a_wait_names_outside_work_a_reason_and_a_check() {
    assert!(parse(&asking("gh", &["run", "list"])).is_ok());
    let without = |field: &str| {
        let mut call = asking("gh", &["run", "list"]);
        call.as_object_mut().unwrap().remove(field);
        parse(&call).unwrap_err()
    };
    assert!(without("waiting_for").contains("ci_run, deployment"));
    assert!(without("reason").contains("reason"));
    assert!(without("check").contains("does not pause for a fixed time"));
    let mut other = asking("gh", &["run", "list"]);
    other["waiting_for"] = json!("tests");
    assert!(parse(&other).unwrap_err().contains("do not wait"));
}

#[test]
fn a_plain_pause_is_refused() {
    let pause = parse(&json!({ "waiting_for": "ci_run", "reason": "CI", "seconds": 90 }));
    assert!(pause
        .unwrap_err()
        .contains("does not pause for a fixed time"));
}

#[test]
fn a_check_that_only_looks_at_this_machine_is_refused() {
    for (program, args) in [
        ("sleep", &["30"][..]),
        ("bash", &["-c", "sleep 30"]),
        ("/bin/cat", &["build.log"]),
        ("ps", &["aux"]),
        ("cargo", &["test"]),
        ("cargo", &[]),
        ("npm", &["run", "build"]),
        ("npm.cmd", &["test"]),
        ("./gradlew", &["build"]),
        ("git", &["status"]),
        ("docker", &["ps"]),
        ("curl", &["-s", "http://localhost:3000/health"]),
    ] {
        let refused = parse(&asking(program, args)).unwrap_err();
        assert!(
            refused.contains("only looks at this machine"),
            "{program}: {refused}"
        );
    }
}

#[test]
fn a_check_that_asks_another_system_is_accepted() {
    for (program, args) in [
        ("gh", &["run", "view", "42"][..]),
        ("curl", &["-s", "https://rusty-edit.dev/"]),
        ("kubectl", &["rollout", "status", "deploy/api"]),
        ("npm", &["view", "rusty", "version"]),
        ("git", &["ls-remote", "origin"]),
        ("scripts/deploy-status.sh", &[]),
    ] {
        assert!(parse(&asking(program, args)).is_ok(), "{program}");
    }
}

#[test]
fn a_check_gets_defaults_and_its_times_are_kept_in_bounds() {
    let request = parse(&asking("gh", &["run", "list"])).unwrap();
    assert_eq!(request.interval, DEFAULT_CHECK_INTERVAL);
    assert_eq!(request.max, DEFAULT_CHECK_WAIT);
    assert_eq!(request.check.program, "gh");

    let mut call = asking("gh", &["run", "list"]);
    call["seconds"] = json!(1);
    call["max_seconds"] = json!(99_999);
    let request = parse(&call).unwrap();
    assert_eq!(request.interval, MIN_CHECK_INTERVAL);
    assert_eq!(request.max, MAX_CHECK_WAIT);
    call["seconds"] = json!(0);
    assert!(parse(&call).is_err());
}

#[test]
fn a_check_is_refused_when_it_is_malformed() {
    let check = |value: serde_json::Value| {
        parse(&json!({ "waiting_for": "ci_run", "reason": "CI", "check": value })).unwrap_err()
    };
    assert!(check(json!({ "program": "" })).contains("empty"));
    assert!(check(json!({ "program": "gh run list" })).contains("check.args"));
    assert!(check(json!({ "program": "gh" })).contains("exactly one"));
    assert!(
        check(json!({ "program": "gh", "until": { "output_matches": "a", "exit_code": 0 } }))
            .contains("exactly one")
    );
    assert!(
        check(json!({ "program": "gh", "until": { "output_matches": "(" } }))
            .contains("regular expression")
    );
}

// ---- conditions ----

#[test]
fn conditions_read_the_output_without_its_trailing_newline() {
    let not_running = Until::parse(None, Some("^(queued|in_progress)$".into()), None).unwrap();
    assert!(!not_running.met("in_progress\n", Some(0)));
    assert!(not_running.met("completed\n", Some(0)));

    let done = Until::parse(Some("success".into()), None, None).unwrap();
    assert!(done.met("conclusion: success", None));

    let exit = Until::parse(None, None, Some(0)).unwrap();
    assert!(exit.met("", Some(0)));
    assert!(!exit.met("", Some(1)));
    assert!(!exit.met("", None));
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
    let mut call = asking("gh", &["run", "list"]);
    call["check"]["cwd"] = json!("rusty-ide");
    let check = parse(&call).unwrap().check;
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

fn until_done(seconds: u64, max_seconds: u64) -> WaitRequest {
    parse(&json!({
        "waiting_for": "ci_run",
        "reason": "CI run",
        "seconds": seconds,
        "max_seconds": max_seconds,
        "check": { "program": "gh", "until": { "output_not_matches": "queued|in_progress" } }
    }))
    .unwrap()
}

async fn wait(request: WaitRequest, name: &str, checker: Box<dyn Checker>) -> WaitOutcome {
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

/// A checker for work that never finishes.
fn running() -> Box<dyn Checker> {
    Box::new(Scripted::new(vec![ran("in_progress")]))
}

/// Starts a wait as call `call-<name>` of agent `agent-<name>`.
fn spawn_wait(
    request: WaitRequest,
    name: &str,
    checker: Box<dyn Checker>,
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
async fn waiting_for_something_already_done_takes_no_time() {
    let checker = Scripted::new(vec![ran("completed")]);
    let outcome = wait(until_done(60, 3600), "done", Box::new(checker)).await;
    assert_eq!(outcome.ended, Ended::ConditionMet);
    assert_eq!(outcome.waited, Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn a_message_wakes_the_wait_of_that_agent_only() {
    let waiting = spawn_wait(
        until_done(60, 600),
        "msg",
        running(),
        CancellationToken::new(),
    );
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
async fn cancelling_the_run_ends_the_wait() {
    let cancel = CancellationToken::new();
    let waiting = spawn_wait(until_done(60, 600), "cancel", running(), cancel.clone());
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
    let outcome = wait(until_done(60, 3600), "until", Box::new(checker)).await;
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
    let outcome = wait(until_done(60, 150), "never", Box::new(checker)).await;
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
        Box::new(checker),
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
    let outcome = wait(until_done(60, 3600), "refused", Box::new(checker)).await;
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
    let outcome = wait(until_done(10, 3600), "failures", Box::new(checker)).await;
    assert_eq!(outcome.ended, Ended::CheckFailed("timed out".into()));
    assert_eq!(outcome.checks, 6);
    assert!(report::result(&outcome).1);
}

#[tokio::test(start_paused = true)]
async fn a_command_that_keeps_exiting_non_zero_does_not_hold_the_model() {
    let broken = || {
        Box::new(Scripted::new(vec![CheckRun::Ran {
            output: "gh: not signed in".into(),
            exit_code: Some(4),
        }]))
    };
    let mut call = asking("gh", &["run", "list"]);
    let outcome = wait(parse(&call).unwrap(), "broken", broken()).await;
    assert_eq!(
        outcome.ended,
        Ended::CheckFailed("it exited with code 4".into())
    );
    assert_eq!(outcome.checks, MAX_CHECK_FAILURES);
    let (text, is_error) = report::result(&outcome);
    assert!(is_error);
    assert!(text.as_str().unwrap().contains("not signed in"));

    // Waiting for an exit code, any other code is just "not yet".
    call["check"]["until"] = json!({ "exit_code": 0 });
    let outcome = wait(parse(&call).unwrap(), "exit", broken()).await;
    assert_eq!(outcome.ended, Ended::TimeUp);
}

#[tokio::test(start_paused = true)]
async fn a_run_s_waits_share_its_budget_and_a_new_run_starts_over() {
    let budget = Budget::default();
    let wait_in = |run_key: &'static str, max_seconds| {
        let budget = budget.clone();
        async move {
            run(
                until_done(600, max_seconds),
                "call-budget".into(),
                "agent-budget".into(),
                run_key,
                &budget,
                running(),
                CancellationToken::new(),
            )
            .await
        }
    };
    assert!(!wait_in("run-1", 3600).await.shortened);
    assert!(!wait_in("run-1", 3000).await.shortened);

    let cut = wait_in("run-1", 1800).await;
    assert!(cut.shortened);
    assert_eq!(cut.waited, Duration::from_secs(600));
    let text = report::result(&cut).0;
    assert!(text.as_str().unwrap().contains("cut to 10m"));

    let refused = wait_in("run-1", 60).await;
    assert_eq!(refused.ended, Ended::BudgetUsed);
    assert_eq!(refused.checks, 0);
    let (text, is_error) = report::result(&refused);
    assert!(is_error);
    assert!(text.as_str().unwrap().contains("Do not wait again"));
    assert_eq!(budget.remaining("run-2"), RUN_BUDGET);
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
    assert_eq!(
        descriptor.input_schema["required"],
        json!(["waiting_for", "reason", "check"])
    );
    let registry = rusty_tool_api::SimpleToolRegistry::new();
    assert!(
        register(&registry).is_none(),
        "a session that cannot run commands is not offered it"
    );
    registry.register(std::sync::Arc::new(Command)).unwrap();
    assert!(register(&registry).is_some());
    assert!(register(&registry).is_none(), "already there");
}

/// A `run_command` that is only looked up, never run.
struct Command;

#[async_trait]
impl rusty_tool_api::ToolExecutor for Command {
    fn descriptor(&self) -> rusty_tool_api::ToolDescriptor {
        rusty_tool_api::ToolDescriptor {
            id: rusty_tool_api::ToolId::new("run_command"),
            name: "run_command".into(),
            description: String::new(),
            input_schema: json!({ "type": "object" }),
        }
    }

    async fn execute(
        &self,
        _input: rusty_tool_api::ToolInput,
        _cancel: CancellationToken,
    ) -> Result<ToolResult, ToolError> {
        Err(ToolError::Internal)
    }
}
