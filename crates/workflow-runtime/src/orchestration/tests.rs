use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use async_trait::async_trait;
use rusty_protocol::commands::PermissionDecision;
use rusty_workflow_core::{
    apply, compile, default_orchestration_definition, error_codes, AttemptDetails,
    CompiledOrchestration, DelegatedRunRef, InputRequest, InputResponse, OrchestrationCommand,
    OrchestrationDefinition, OrchestrationEvent, OrchestrationNodeId, OrchestrationNodeKind,
    OrchestrationOutcome, OrchestrationRunId, OrchestrationRunState, OrchestrationStatus,
    Responder, RetryReason, RunOptions, SchemaReference, StepStatus, ToolScope, VerificationCheck,
};
use serde_json::{json, Value};
use tokio::sync::{watch, Notify};
use tokio_util::sync::CancellationToken;

use super::*;

// ---------------------------------------------------------------------------
// Scripted agent
// ---------------------------------------------------------------------------

enum Behavior {
    Return(Result<Value, AgentExecutionError>),
    /// Ask for a permission, then return `Value` once a decision arrives.
    AskPermission(Value),
    /// Wait until released, then return `Value`.
    Gate(Arc<Notify>, Value),
    /// Block until cancelled and record that cancellation arrived.
    AwaitCancel(Arc<AtomicBool>),
    ExhaustUsage,
    /// Report these tool calls (name, arguments) as done, then return `Value`.
    Tools(Vec<(&'static str, Value)>, Value),
    /// Start a tool call that sends nothing for this long (a long command, or
    /// one waiting for approval), then complete it and return `Value`.
    SlowTool(Duration, Value),
    /// Wait for the user's steer message, record its text, then return `Value`.
    AwaitSteer(Value),
}

fn agent_event(event: rusty_protocol::events::AgentEvent) -> StepSignal {
    use rusty_protocol::{
        events::{AgentEventEnvelope, EventVisibility},
        ids::{AgentId, EventId, SessionId, Timestamp},
    };
    StepSignal::Agent(Box::new(AgentEventEnvelope {
        event_id: EventId::new(),
        session_id: SessionId::new(),
        agent_id: AgentId::new(),
        parent_agent_id: None,
        run_id: None,
        agent_sequence: 0,
        session_sequence: None,
        timestamp: Timestamp::now(),
        visibility: EventVisibility::User,
        event,
    }))
}

fn tool_requested(
    context: &StepContext,
    name: &str,
    arguments: Value,
) -> rusty_protocol::ids::ToolCallId {
    let id = rusty_protocol::ids::ToolCallId::new();
    context.signal(agent_event(
        rusty_protocol::events::AgentEvent::ToolCallRequested {
            call: rusty_protocol::tools::ToolCall {
                id,
                name: name.into(),
                arguments,
            },
        },
    ));
    id
}

fn tool_completed(context: &StepContext, call_id: rusty_protocol::ids::ToolCallId) {
    context.signal(agent_event(
        rusty_protocol::events::AgentEvent::ToolCallCompleted {
            call_id,
            result: rusty_protocol::tools::ToolResultSummary {
                has_error: false,
                output_preview: String::new(),
                hints: Vec::new(),
            },
        },
    ));
}

#[derive(Default)]
struct ScriptedAgent {
    behaviors: Mutex<VecDeque<Behavior>>,
    requests: Mutex<Vec<AgentStepRequest>>,
    decisions: Mutex<Vec<(String, bool)>>,
    steers: Mutex<Vec<String>>,
}

impl ScriptedAgent {
    fn new(behaviors: Vec<Behavior>) -> Arc<Self> {
        Arc::new(Self {
            behaviors: Mutex::new(behaviors.into()),
            ..Self::default()
        })
    }

    fn requests(&self) -> Vec<AgentStepRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl AgentStepExecutor for ScriptedAgent {
    async fn execute(
        &self,
        request: AgentStepRequest,
        mut context: StepContext,
    ) -> Result<AgentStepOutput, AgentExecutionError> {
        context.signal(StepSignal::Delegated(DelegatedRunRef {
            session_id: Some(format!("session-{}", request.attempt)),
            agent_id: Some("agent".into()),
            agent_run_id: Some(format!("run-{}", request.attempt)),
        }));
        self.requests.lock().unwrap().push(request);
        let behavior = self
            .behaviors
            .lock()
            .unwrap()
            .pop_front()
            .expect("scripted behavior");
        let value = match behavior {
            Behavior::Return(result) => result?,
            Behavior::ExhaustUsage => {
                context.signal(StepSignal::Usage(rusty_workflow_core::UsageSummary {
                    model_requests: 2,
                    ..Default::default()
                }));
                context.cancellation.cancelled().await;
                return Err(AgentExecutionError::new("cancelled", "budget cancelled"));
            }
            Behavior::AskPermission(value) => {
                context.signal(StepSignal::PermissionRequested {
                    permission_id: "perm-1".into(),
                    tool_name: "fs.edit".into(),
                });
                let resolution = context.permissions.recv().await.expect("decision");
                self.decisions.lock().unwrap().push((
                    resolution.permission_id,
                    matches!(resolution.decision, PermissionDecision::Approved),
                ));
                value
            }
            Behavior::Gate(gate, value) => {
                gate.notified().await;
                value
            }
            Behavior::AwaitSteer(value) => {
                let input = context.steers.recv().await.expect("a steer message");
                self.steers.lock().unwrap().push(input.text);
                value
            }
            Behavior::Tools(calls, value) => {
                for (name, arguments) in calls {
                    let id = tool_requested(&context, name, arguments);
                    tool_completed(&context, id);
                }
                value
            }
            Behavior::SlowTool(quiet, value) => {
                let id = tool_requested(&context, "run_check", json!({ "check": "test" }));
                tokio::select! {
                    _ = tokio::time::sleep(quiet) => {}
                    _ = context.cancellation.cancelled() => {
                        return Err(AgentExecutionError::new("cancelled", "cancelled during the call"));
                    }
                }
                tool_completed(&context, id);
                value
            }
            Behavior::AwaitCancel(flag) => {
                context.cancellation.cancelled().await;
                flag.store(true, Ordering::SeqCst);
                return Err(AgentExecutionError::new("cancelled", "cancelled"));
            }
        };
        Ok(AgentStepOutput { value })
    }
}

fn report(status: &str) -> Value {
    json!({ "summary": "done", "status": status, "artifacts": [], "claimsToVerify": [] })
}

fn ok(value: Value) -> Behavior {
    Behavior::Return(Ok(value))
}

fn compiled(definition: OrchestrationDefinition) -> Arc<CompiledOrchestration> {
    Arc::new(compile(definition).expect("definition compiles"))
}

fn runner(agent: Arc<ScriptedAgent>) -> OrchestrationRunner {
    OrchestrationRunner::new(compiled(default_orchestration_definition()), agent)
        .with_available_tools(["fs.read".to_string(), "fs.edit".to_string()])
}

fn input() -> Value {
    json!({ "request": "do the work" })
}

fn run_id(value: &str) -> OrchestrationRunId {
    OrchestrationRunId::from(value)
}

fn node(value: &str) -> OrchestrationNodeId {
    OrchestrationNodeId::from(value)
}

async fn wait_until(
    watch: &mut watch::Receiver<OrchestrationRunState>,
    predicate: impl Fn(&OrchestrationRunState) -> bool,
) {
    tokio::time::timeout(
        Duration::from_secs(5),
        watch.wait_for(|state| predicate(state)),
    )
    .await
    .expect("state reached in time")
    .expect("run still alive");
}

fn event_kinds(output: &OrchestrationRunOutput) -> Vec<&OrchestrationEvent> {
    output
        .events
        .iter()
        .map(|envelope| &envelope.event)
        .collect()
}

// ---------------------------------------------------------------------------
// Flow
// ---------------------------------------------------------------------------

#[tokio::test]
async fn default_flow_executes_input_agent_verify_and_output() {
    let agent = ScriptedAgent::new(vec![ok(report("completed"))]);
    let output = runner(agent.clone())
        .run(run_id("test-run"), input(), CancellationToken::new())
        .await
        .expect("run succeeds");

    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    assert_eq!(output.result.status, OrchestrationOutcome::Completed);
    assert_eq!(output.result.output, Some(report("completed")));
    assert_eq!(agent.requests().len(), 1);
    assert_eq!(
        agent.requests()[0].tools,
        vec!["fs.edit".to_string(), "fs.read".to_string()],
        "inherit resolves to the host's explicit tool list"
    );

    // Every agent attempt is correlated to its node and delegated run.
    let correlations = output.agent_correlations();
    assert_eq!(correlations.len(), 1);
    assert_eq!(correlations[0].node_id, node("execute"));
    assert_eq!(
        correlations[0].delegated.agent_run_id.as_deref(),
        Some("run-1")
    );

    // The verify step records evidence and a structured report.
    let verify = &output.state.steps[&node("verify")];
    assert_eq!(verify.output.as_ref().unwrap()["passed"], json!(true));
    assert!(verify.attempts[0].details.evidence.iter().all(|e| e.passed));

    // Sequences are gap-free and completion is the last event.
    let sequences: Vec<_> = output.events.iter().map(|e| e.sequence).collect();
    assert_eq!(sequences, (1..=sequences.len() as u64).collect::<Vec<_>>());
    assert_eq!(
        event_kinds(&output).last(),
        Some(&&OrchestrationEvent::RunCompleted)
    );
}

#[tokio::test]
async fn invalid_agent_output_is_retried_with_the_validation_errors_as_feedback() {
    let agent = ScriptedAgent::new(vec![
        ok(json!({ "status": "completed" })),
        ok(report("completed")),
    ]);
    let output = runner(agent.clone())
        .run(run_id("retry-run"), input(), CancellationToken::new())
        .await
        .expect("retry succeeds");

    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    let requests = agent.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].feedback.is_empty());
    assert_eq!(requests[1].feedback[0].code, "invalid_structured_output");
    assert!(requests[1].feedback[0].message.contains("summary"));
    assert_eq!(output.state.steps[&node("execute")].attempts.len(), 2);
}

#[tokio::test]
async fn retryable_executor_failure_is_retried() {
    let agent = ScriptedAgent::new(vec![
        Behavior::Return(Err(AgentExecutionError::retryable(
            "BACKEND_ERROR",
            "Timeout",
            RetryReason::BackendTimeout,
        ))),
        ok(report("completed")),
    ]);
    let output = runner(agent.clone())
        .run(run_id("backend-retry"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    assert_eq!(agent.requests().len(), 2);
    assert_eq!(
        output.agent_correlations().len(),
        2,
        "failed attempt correlated too"
    );
}

#[tokio::test]
async fn verification_failure_reruns_the_agent_with_the_issues() {
    let agent = ScriptedAgent::new(vec![ok(report("blocked")), ok(report("completed"))]);
    let output = runner(agent.clone())
        .run(run_id("verify-retry"), input(), CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    let requests = agent.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].feedback[0].code, "verification_failed");
    assert!(requests[1].feedback[0].message.contains("blocked"));
    let verify = &output.state.steps[&node("verify")];
    assert_eq!(verify.attempts.len(), 2);
    assert!(!verify.attempts[0].details.evidence.iter().all(|e| e.passed));
}

#[tokio::test]
async fn a_rerun_step_picks_up_from_what_its_previous_attempt_did() {
    let agent = ScriptedAgent::new(vec![
        Behavior::Tools(
            vec![
                ("fs.edit", json!({ "path": "src/parser.rs" })),
                ("run_command", json!({ "command": "cargo test" })),
            ],
            report("blocked"),
        ),
        ok(report("completed")),
    ]);
    let output = runner(agent.clone())
        .run(run_id("rerun-context"), input(), CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    let requests = agent.requests();
    assert!(requests[0].previous_attempt.is_none());
    let previous = requests[1]
        .previous_attempt
        .as_deref()
        .expect("previous attempt");
    assert!(previous.starts_with("Attempt 1 finished"), "{previous}");
    assert!(previous.contains("- Changed: src/parser.rs"), "{previous}");
    assert!(previous.contains("`cargo test` (passed)"), "{previous}");
    assert!(
        previous.contains("blocked"),
        "the result it handed on: {previous}"
    );
    let agent_step = &output.state.steps[&node("execute")];
    assert_eq!(
        agent_step.attempts[0].details.actions.files_changed,
        vec!["src/parser.rs"]
    );
    // The default flow's step sees only its own inputs.
    assert!(requests.iter().all(|request| request.journal.is_none()));
}

#[tokio::test]
async fn a_step_with_access_to_all_steps_is_shown_their_records() {
    let mut definition = default_orchestration_definition();
    for node in &mut definition.nodes {
        if let OrchestrationNodeKind::Agent(config) = &mut node.kind {
            config.context_access = rusty_workflow_core::ContextAccess::All;
        }
    }
    let agent = ScriptedAgent::new(vec![ok(report("blocked")), ok(report("completed"))]);
    OrchestrationRunner::new(compiled(definition), agent.clone())
        .with_available_tools(["fs.read".to_string(), "fs.edit".to_string()])
        .run(run_id("journal"), input(), CancellationToken::new())
        .await
        .unwrap();

    let requests = agent.requests();
    assert!(
        requests[0].journal.is_none(),
        "nothing ran before the first attempt"
    );
    let journal = requests[1].journal.as_deref().expect("journal");
    assert!(
        journal.contains("Rejected:"),
        "the verifier's rejection: {journal}"
    );
}

#[test]
fn context_access_may_only_name_other_steps_of_the_flow() {
    let mut definition = default_orchestration_definition();
    for node in &mut definition.nodes {
        if let OrchestrationNodeKind::Agent(config) = &mut node.kind {
            config.context_access =
                rusty_workflow_core::ContextAccess::Steps(vec![node.id.clone(), "nope".into()]);
        }
    }
    let error = compile(definition).expect_err("invalid access");
    assert_eq!(
        error
            .issues
            .iter()
            .filter(|issue| issue.code == "invalid_context_access")
            .count(),
        2
    );
}

/// The default flow, judged criterion by criterion instead of by a status.
fn criteria_definition() -> OrchestrationDefinition {
    let mut definition = default_orchestration_definition();
    let open = SchemaReference::Inline {
        name: "report".into(),
        schema: json!({"type": "object"}),
    };
    definition.output_contract.schema = open.clone();
    for node in &mut definition.nodes {
        match &mut node.kind {
            OrchestrationNodeKind::Agent(_) => node.output_schema = Some(open.clone()),
            OrchestrationNodeKind::Verify(config) => {
                config.checks = vec![VerificationCheck::Criteria {
                    pointer: "/report/criteria".into(),
                    plan_pointer: None,
                    block_on: vec!["fail".into()],
                    defer: vec!["manual".into()],
                    max_deferred: None,
                }];
            }
            _ => {}
        }
    }
    definition
}

fn judged(first: &str, second: &str) -> Value {
    json!({"summary": "done", "criteria": [
        {"id": "C1", "status": first, "evidence": "unit test"},
        {"id": "C2", "status": second, "evidence": "needs a phone", "how_to_test": "Tap Share on iOS."}
    ]})
}

#[tokio::test]
async fn manual_only_criteria_pass_the_gate_and_are_reported() {
    let agent = ScriptedAgent::new(vec![ok(judged("pass", "manual"))]);
    let output = OrchestrationRunner::new(compiled(criteria_definition()), agent.clone())
        .with_available_tools(Vec::<String>::new())
        .run(run_id("criteria-manual"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    assert_eq!(agent.requests().len(), 1, "nothing was sent back");
    let gate = output.state.steps[&node("verify")].output.as_ref().unwrap();
    assert_eq!(
        gate["manual_checks"],
        json!([{"id": "C2", "how_to_test": "Tap Share on iOS.", "evidence": "needs a phone"}])
    );
}

#[tokio::test]
async fn failed_criteria_go_back_without_the_manual_ones() {
    let agent = ScriptedAgent::new(vec![
        ok(judged("fail", "manual")),
        ok(judged("pass", "manual")),
    ]);
    let output = OrchestrationRunner::new(compiled(criteria_definition()), agent.clone())
        .with_available_tools(Vec::<String>::new())
        .run(run_id("criteria-repair"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    assert_eq!(
        output.state.steps[&node("verify")].output.as_ref().unwrap()["manual_checks"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    let requests = agent.requests();
    assert_eq!(requests.len(), 2);
    let feedback = &requests[1].feedback[0].message;
    let (unmet, manual) = feedback
        .split_once("Left for the user to check by hand")
        .expect("manual criteria are listed apart");
    assert!(unmet.contains("C1 [fail]"), "{feedback}");
    assert!(!unmet.contains("C2"), "{feedback}");
    assert!(manual.contains("C2 [manual]"), "{feedback}");
}

#[tokio::test]
async fn persistent_verification_failure_fails_the_run() {
    let agent = ScriptedAgent::new(vec![ok(report("blocked")), ok(report("failed"))]);
    let output = runner(agent)
        .run(run_id("verify-fail"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.result.status, OrchestrationOutcome::Failed);
    assert_eq!(output.result.error.unwrap().code, "verification_failed");
}

#[tokio::test]
async fn explicit_continuation_repairs_a_failed_verification_from_build() {
    let agent = ScriptedAgent::new(vec![
        ok(report("blocked")),
        ok(report("failed")),
        ok(report("completed")),
    ]);
    let runner = runner(agent.clone());
    let failed = runner
        .run(run_id("verify-failed"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(failed.state.failed_step, Some(node("verify")));

    let resumed = runner
        .retry_failed(
            failed.state,
            run_id("verify-continued"),
            "fix the remaining work".into(),
        )
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert_eq!(resumed.state.status, OrchestrationStatus::Completed);
    let requests = agent.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].node_id, node("execute"));
    assert!(requests[2]
        .feedback
        .iter()
        .any(|error| error.code == "verification_failed"));
    assert!(requests[2]
        .feedback
        .iter()
        .any(|error| error.message.contains("fix the remaining work")));
}

#[tokio::test]
async fn a_continuation_gives_the_repair_target_its_retries_again() {
    // Two attempts fail the run; after the user continues, a rejected repair
    // is sent back again instead of failing the run after one more attempt.
    let agent = ScriptedAgent::new(vec![
        ok(report("blocked")),
        ok(report("failed")),
        ok(report("failed")),
        ok(report("completed")),
    ]);
    let runner = runner(agent.clone());
    let failed = runner
        .run(run_id("budget-failed"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(failed.state.failed_step, Some(node("verify")));
    let resumed = runner
        .retry_failed(failed.state, run_id("budget-continued"), "continue".into())
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert_eq!(resumed.state.status, OrchestrationStatus::Completed);
    assert_eq!(agent.requests().len(), 4);
}

#[tokio::test]
async fn unresolvable_artifacts_fail_verification() {
    struct Missing;
    #[async_trait]
    impl ArtifactResolver for Missing {
        async fn resolve(&self, _: &str, reference: &str) -> Result<(), String> {
            Err(format!("{reference} does not exist"))
        }
    }
    let claimed = json!({
        "summary": "wrote it", "status": "completed", "claimsToVerify": [],
        "artifacts": [{ "kind": "file", "reference": "src/reset.rs" }]
    });
    let agent = ScriptedAgent::new(vec![ok(claimed.clone()), ok(claimed)]);
    let output = runner(agent)
        .with_artifacts(Arc::new(Missing))
        .run(run_id("artifacts"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.result.status, OrchestrationOutcome::Failed);
    assert!(output
        .result
        .error
        .unwrap()
        .message
        .contains("src/reset.rs"));
}

#[tokio::test]
async fn invalid_input_fails_before_agent_execution() {
    let agent = ScriptedAgent::new(Vec::new());
    let output = runner(agent.clone())
        .run(
            run_id("invalid-input"),
            json!({ "request": "" }),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Failed);
    assert_eq!(output.result.error.unwrap().code, "invalid_input");
    assert!(agent.requests().is_empty());
}

// ---------------------------------------------------------------------------
// Tool scope
// ---------------------------------------------------------------------------

fn with_tool_scope(scope: ToolScope) -> OrchestrationDefinition {
    let mut definition = default_orchestration_definition();
    for node in &mut definition.nodes {
        if let OrchestrationNodeKind::Agent(config) = &mut node.kind {
            config.tools = scope.clone();
        }
    }
    definition
}

#[tokio::test]
async fn unknown_allow_listed_tools_are_rejected_before_any_side_effect() {
    let agent = ScriptedAgent::new(Vec::new());
    let error = OrchestrationRunner::new(
        compiled(with_tool_scope(ToolScope::AllowList(vec![
            "shell.exec".into()
        ]))),
        agent.clone(),
    )
    .with_available_tools(["fs.read".to_string()])
    .start(run_id("unknown-tool"), input())
    .err()
    .expect("rejected");
    assert!(
        matches!(error, OrchestrationRuntimeError::UnknownTools(tools) if tools == ["shell.exec"])
    );
    assert!(agent.requests().is_empty());
}

#[tokio::test]
async fn allow_lists_are_passed_through_and_inherit_without_a_host_list_fails_closed() {
    let agent = ScriptedAgent::new(vec![ok(report("completed"))]);
    OrchestrationRunner::new(
        compiled(with_tool_scope(ToolScope::AllowList(
            vec!["fs.read".into()],
        ))),
        agent.clone(),
    )
    .run(run_id("allow"), input(), CancellationToken::new())
    .await
    .unwrap();
    assert_eq!(agent.requests()[0].tools, vec!["fs.read".to_string()]);

    let agent = ScriptedAgent::new(Vec::new());
    let output =
        OrchestrationRunner::new(compiled(default_orchestration_definition()), agent.clone())
            .run(run_id("inherit"), input(), CancellationToken::new())
            .await
            .unwrap();
    assert_eq!(output.result.error.unwrap().code, "tool_scope_unresolved");
    assert!(agent.requests().is_empty());
}

// ---------------------------------------------------------------------------
// Control: permissions, pause/resume, cancellation, budgets
// ---------------------------------------------------------------------------

#[tokio::test]
async fn permission_requests_are_surfaced_and_resolved_through_the_handle() {
    let agent = ScriptedAgent::new(vec![Behavior::AskPermission(report("completed"))]);
    let mut handle = runner(agent.clone())
        .start(run_id("perm"), input())
        .unwrap();
    let mut updates = handle.subscribe();
    let mut watch = handle.watch();

    wait_until(&mut watch, |state| {
        state.status == OrchestrationStatus::WaitingForPermission
    })
    .await;
    let snapshot = handle.snapshot();
    assert_eq!(
        snapshot.steps[&node("execute")].pending_permissions,
        vec!["perm-1".to_string()]
    );
    assert!(handle
        .resolve_permission("perm-other", PermissionDecision::Approved)
        .await
        .is_err());
    handle
        .resolve_permission("perm-1", PermissionDecision::Denied)
        .await
        .unwrap();

    let output = handle.wait().await.unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    assert_eq!(
        *agent.decisions.lock().unwrap(),
        vec![("perm-1".to_string(), false)]
    );
    let mut saw_request = false;
    while let Ok(update) = updates.try_recv() {
        if let OrchestrationUpdate::Event(envelope) = update {
            saw_request |= matches!(
                envelope.event,
                OrchestrationEvent::PermissionRequested { ref permission_id, .. } if permission_id == "perm-1"
            );
        }
    }
    assert!(saw_request);
}

#[tokio::test]
async fn steer_messages_reach_the_running_steps_agent() {
    let agent = ScriptedAgent::new(vec![
        Behavior::AwaitSteer(report("completed")),
        ok(report("completed")),
    ]);
    // Sent at once, it may arrive before the step's agent exists: it is held until then.
    let handle = runner(agent.clone())
        .start(run_id("steer"), input())
        .unwrap();
    handle
        .steer(rusty_protocol::commands::UserInput {
            text: "only touch the parser".into(),
            attachments: vec![],
        })
        .await
        .unwrap();

    let output = handle.wait().await.unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    assert_eq!(
        *agent.steers.lock().unwrap(),
        vec!["only touch the parser".to_string()]
    );
}

#[tokio::test]
async fn pause_holds_the_next_step_until_resume() {
    let gate = Arc::new(Notify::new());
    let agent = ScriptedAgent::new(vec![Behavior::Gate(gate.clone(), report("completed"))]);
    let handle = runner(agent).start(run_id("pause"), input()).unwrap();
    let mut watch = handle.watch();

    wait_until(&mut watch, |state| {
        state.steps[&node("execute")].status == StepStatus::Running
    })
    .await;
    handle.pause().await.unwrap();
    assert!(handle.pause().await.is_err(), "double pause is rejected");
    gate.notify_one();

    wait_until(&mut watch, |state| {
        state.status == OrchestrationStatus::Paused
    })
    .await;
    let paused = handle.snapshot();
    assert_eq!(paused.steps[&node("execute")].status, StepStatus::Succeeded);
    assert_eq!(paused.steps[&node("verify")].status, StepStatus::Ready);
    assert!(paused.steps[&node("verify")].attempts.is_empty());

    handle.resume().await.unwrap();
    let output = handle.wait().await.unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
}

#[tokio::test]
async fn cancellation_propagates_to_the_delegated_attempt() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let agent = ScriptedAgent::new(vec![Behavior::AwaitCancel(cancelled.clone())]);
    let handle = runner(agent).start(run_id("cancel"), input()).unwrap();
    let mut watch = handle.watch();
    wait_until(&mut watch, |state| {
        state.steps[&node("execute")].status == StepStatus::Running
    })
    .await;
    handle.cancel();
    let output = handle.wait().await.unwrap();

    assert_eq!(output.result.status, OrchestrationOutcome::Cancelled);
    assert_eq!(
        output.state.steps[&node("execute")].status,
        StepStatus::Cancelled
    );
    assert_eq!(
        output.state.steps[&node("verify")].status,
        StepStatus::Skipped
    );
    // The attempt's own token fired, so its delegated session was told to stop.
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(cancelled.load(Ordering::SeqCst));
}

#[tokio::test]
async fn cancellation_before_start_prevents_agent_execution() {
    let agent = ScriptedAgent::new(Vec::new());
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let output = runner(agent.clone())
        .run(run_id("cancelled"), input(), cancellation)
        .await
        .unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Cancelled);
    assert!(agent.requests().is_empty());
}

#[tokio::test]
async fn elapsed_budget_aborts_a_hanging_step() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let agent = ScriptedAgent::new(vec![Behavior::AwaitCancel(cancelled.clone())]);
    let mut definition = default_orchestration_definition();
    definition.policies.max_elapsed_ms = Some(50);
    let output = OrchestrationRunner::new(compiled(definition), agent)
        .with_available_tools(Vec::<String>::new())
        .run(run_id("elapsed"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        output.result.error.unwrap().code,
        error_codes::BUDGET_EXHAUSTED
    );
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(cancelled.load(Ordering::SeqCst));
}

#[tokio::test]
async fn stalled_step_is_cancelled_and_retried() {
    let cancelled = Arc::new(AtomicBool::new(false));
    let agent = ScriptedAgent::new(vec![
        Behavior::AwaitCancel(cancelled.clone()),
        ok(report("completed")),
    ]);
    let mut definition = default_orchestration_definition();
    definition.policies.stall_timeout_ms = Some(50);
    let output = OrchestrationRunner::new(compiled(definition), agent.clone())
        .with_available_tools(Vec::<String>::new())
        .run(run_id("stall-retry"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    assert_eq!(agent.requests().len(), 2);
    assert!(
        cancelled.load(Ordering::SeqCst),
        "stalled attempt was told to stop"
    );
    let attempts = &output.state.steps[&node("execute")].attempts;
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0].error.as_ref().unwrap().code, "step_stalled");
}

#[tokio::test]
async fn a_tool_call_in_flight_is_not_a_stall() {
    // A check that runs for ten minutes, or waits that long for the user to
    // approve it, sends nothing meanwhile; the step is still working.
    let agent = ScriptedAgent::new(vec![Behavior::SlowTool(
        Duration::from_millis(200),
        report("completed"),
    )]);
    let mut definition = default_orchestration_definition();
    definition.policies.stall_timeout_ms = Some(50);
    for node in definition.nodes.iter_mut() {
        node.retry.max_attempts = 1;
    }
    let output = OrchestrationRunner::new(compiled(definition), agent.clone())
        .with_available_tools(Vec::<String>::new())
        .run(run_id("slow-tool"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        output.state.status,
        OrchestrationStatus::Completed,
        "{:?}",
        output.result
    );
    assert_eq!(
        agent.requests().len(),
        1,
        "the attempt was not cancelled and retried"
    );
}

#[tokio::test]
async fn stalled_step_without_retries_fails_the_run() {
    let agent = ScriptedAgent::new(vec![Behavior::AwaitCancel(Arc::new(AtomicBool::new(
        false,
    )))]);
    let mut definition = default_orchestration_definition();
    definition.policies.stall_timeout_ms = Some(50);
    for node in definition.nodes.iter_mut() {
        node.retry.max_attempts = 1;
    }
    let output = OrchestrationRunner::new(compiled(definition), agent)
        .with_available_tools(Vec::<String>::new())
        .run(run_id("stall-fail"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.result.status, OrchestrationOutcome::Failed);
    assert_eq!(output.result.error.unwrap().code, "step_stalled");
}

// ---------------------------------------------------------------------------
// Durability and restoration
// ---------------------------------------------------------------------------

struct FailingStore;

#[async_trait]
impl OrchestrationStore for FailingStore {
    async fn commit(
        &self,
        _: &[OrchestrationEventEnvelope],
        _: &OrchestrationSnapshot,
    ) -> Result<(), OrchestrationStoreError> {
        Err(std::io::Error::other("disk full").into())
    }
    async fn load_snapshot(
        &self,
        _: &OrchestrationRunId,
    ) -> Result<Option<OrchestrationSnapshot>, OrchestrationStoreError> {
        Ok(None)
    }
    async fn load_events(
        &self,
        _: &OrchestrationRunId,
    ) -> Result<Vec<OrchestrationEventEnvelope>, OrchestrationStoreError> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn persistence_failure_halts_before_anything_is_published_or_executed() {
    let agent = ScriptedAgent::new(Vec::new());
    let mut handle = runner(agent.clone())
        .with_store(Arc::new(FailingStore))
        .start(run_id("disk-full"), input())
        .unwrap();
    let mut updates = handle.subscribe();
    let error = handle.wait().await.expect_err("fails closed");
    assert!(matches!(error, OrchestrationRuntimeError::Persistence(_)));
    assert!(updates.try_recv().is_err(), "nothing published");
    assert!(agent.requests().is_empty());
}

#[tokio::test]
async fn completed_runs_are_durable_and_completion_is_committed() {
    let store = Arc::new(InMemoryOrchestrationStore::new());
    let agent = ScriptedAgent::new(vec![ok(report("completed"))]);
    let output = runner(agent)
        .with_store(store.clone())
        .run(run_id("durable"), input(), CancellationToken::new())
        .await
        .unwrap();

    let events = store.load_events(&run_id("durable")).await.unwrap();
    assert_eq!(events, output.events);
    let snapshot = store
        .load_snapshot(&run_id("durable"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.state, output.state);
    assert_eq!(snapshot.last_sequence, events.len() as u64);
    assert_eq!(
        snapshot.result.unwrap().status,
        OrchestrationOutcome::Completed
    );
}

/// Commit a state built directly with the reducer, as if a previous process
/// had stopped right there.
async fn seed(
    store: &dyn OrchestrationStore,
    compiled: &CompiledOrchestration,
    steps: impl FnOnce(&mut OrchestrationRunState),
) {
    let mut state = OrchestrationRunState::new(run_id("crashed"), compiled);
    apply(
        compiled,
        &mut state,
        OrchestrationCommand::Start { input: input() },
    )
    .unwrap();
    steps(&mut state);
    store
        .commit(
            &[],
            &OrchestrationSnapshot {
                state,
                last_sequence: 0,
                elapsed_ms: 0,
                result: None,
            },
        )
        .await
        .unwrap();
}

fn step(
    compiled: &CompiledOrchestration,
    state: &mut OrchestrationRunState,
    name: &str,
    output: Option<Value>,
) {
    apply(
        compiled,
        state,
        OrchestrationCommand::StepAdmitted {
            node_id: node(name),
            attempt: 1,
        },
    )
    .unwrap();
    if let Some(output) = output {
        apply(
            compiled,
            state,
            OrchestrationCommand::StepSucceeded {
                node_id: node(name),
                attempt: 1,
                output,
                details: AttemptDetails::default(),
            },
        )
        .unwrap();
    }
}

#[tokio::test]
async fn resume_does_not_repeat_completed_steps() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(FileOrchestrationStore::new(dir.path()));
    let compiled = compiled(default_orchestration_definition());
    seed(store.as_ref(), &compiled, |state| {
        step(&compiled, state, "input", Some(input()));
        step(&compiled, state, "execute", Some(report("completed")));
    })
    .await;

    let agent = ScriptedAgent::new(Vec::new());
    let output = OrchestrationRunner::new(compiled.clone(), agent.clone())
        .with_store(store.clone())
        .resume(run_id("crashed"))
        .await
        .unwrap()
        .wait()
        .await
        .unwrap();

    assert_eq!(output.result.status, OrchestrationOutcome::Completed);
    assert!(agent.requests().is_empty(), "execute is not re-run");
    assert_eq!(output.state.steps[&node("execute")].attempts.len(), 1);
    assert_eq!(output.events[0].event, OrchestrationEvent::RunRestored);
    assert_eq!(output.events[0].sequence, 1);

    // Finished runs cannot be resumed again.
    let error = OrchestrationRunner::new(compiled, agent)
        .with_store(store)
        .resume(run_id("crashed"))
        .await
        .err()
        .expect("finished");
    assert!(matches!(error, OrchestrationRuntimeError::RunFinished(_)));
}

#[tokio::test]
async fn resume_fails_closed_on_an_interrupted_agent_attempt() {
    let store = Arc::new(InMemoryOrchestrationStore::new());
    let compiled = compiled(default_orchestration_definition());
    seed(store.as_ref(), &compiled, |state| {
        step(&compiled, state, "input", Some(input()));
        step(&compiled, state, "execute", None);
    })
    .await;

    let agent = ScriptedAgent::new(Vec::new());
    let output = OrchestrationRunner::new(compiled, agent.clone())
        .with_store(store)
        .resume(run_id("crashed"))
        .await
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert_eq!(
        output.result.error.unwrap().code,
        error_codes::INDETERMINATE_ATTEMPT
    );
    assert!(agent.requests().is_empty());
}

#[tokio::test]
async fn resume_rejects_an_edited_definition() {
    let store = Arc::new(InMemoryOrchestrationStore::new());
    let original = compiled(default_orchestration_definition());
    seed(store.as_ref(), &original, |_| {}).await;
    let mut edited = default_orchestration_definition();
    edited.name = "Edited in place".into();
    let error = OrchestrationRunner::new(compiled(edited), ScriptedAgent::new(Vec::new()))
        .with_store(store)
        .resume(run_id("crashed"))
        .await
        .err()
        .expect("rejected");
    assert!(matches!(error, OrchestrationRuntimeError::Restore(_)));
}

#[tokio::test]
async fn file_store_rejects_path_like_run_ids() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileOrchestrationStore::new(dir.path());
    assert!(matches!(
        store.load_snapshot(&run_id("../escape")).await,
        Err(OrchestrationStoreError::InvalidRunId(_))
    ));
}

// ---------------------------------------------------------------------------
// End to end through a real session
// ---------------------------------------------------------------------------

mod isolated_session {
    use rusty_protocol::{
        backend::{
            BackendCapabilities, BackendDescriptor, ExecutionError, ExecutionEvent,
            ExecutionRequest, ExecutionResult,
        },
        ids::{RequestId, SessionId},
        usage::{Cost, ModelUsage},
    };
    use rusty_workflow_core::{SchemaReference, StructuredOutputMode, VerificationCheck};
    use tokio::sync::broadcast;

    use super::*;
    use crate::session_agent_executor::IsolatedSessionAgentExecutor;
    use rusty_runtime::{
        session_runtime::SessionRuntime,
        testing::{FakeBackend, FakeToolRegistry},
        traits::{EventSink, ExecutionBackend},
        workspace::FakeWorkspace,
    };

    struct NoopSink;
    impl EventSink for NoopSink {
        fn send(&self, _: rusty_protocol::events::AgentEventEnvelope) {}
    }

    #[tokio::test]
    async fn default_workflow_runs_through_an_isolated_session() {
        let request_id = RequestId::new();
        let result = ExecutionResult {
            request_id,
            usage: ModelUsage::default(),
            cost: Cost::default(),
            finish_reason: "end_turn".into(),
        };
        let backend = FakeBackend::new()
            .with_events(vec![
                ExecutionEvent::TextDelta {
                    request_id,
                    delta: report("completed").to_string(),
                },
                ExecutionEvent::Completed {
                    request_id,
                    result: result.clone(),
                },
            ])
            .with_result(result);
        let parent = Arc::new(SessionRuntime::new(
            SessionId::new(),
            Arc::new(backend),
            Arc::new(FakeToolRegistry::new()),
            Arc::new(FakeWorkspace::new()),
            Arc::new(NoopSink),
        ));

        let mut handle = OrchestrationRunner::new(
            compiled(default_orchestration_definition()),
            Arc::new(IsolatedSessionAgentExecutor::new(parent.clone())),
        )
        .with_available_tools(Vec::<String>::new())
        .start(run_id("e2e"), input())
        .unwrap();
        let mut updates = handle.subscribe();
        let output = handle.wait().await.unwrap();

        assert_eq!(
            output.result.status,
            OrchestrationOutcome::Completed,
            "{:?}",
            output.result
        );
        assert_eq!(output.result.output, Some(report("completed")));

        let correlation = &output.agent_correlations()[0];
        assert_eq!(correlation.node_id, node("execute"));
        let delegated_session = correlation.delegated.session_id.clone().unwrap();
        assert_ne!(delegated_session, parent.session_id.to_string(), "isolated");
        assert!(correlation.delegated.agent_run_id.is_some());

        let mut agent_events = 0;
        while let Ok(update) = updates.try_recv() {
            if let OrchestrationUpdate::Agent(event) = update {
                assert_eq!(event.correlation.node_id, node("execute"));
                assert_eq!(event.envelope.session_id.to_string(), delegated_session);
                agent_events += 1;
            }
        }
        assert!(agent_events > 0, "delegated agent events are republished");
    }

    /// Keeps every request it is sent, and otherwise behaves as the wrapped
    /// backend -- which, like the OpenAI-compatible integration, advertises
    /// native structured output whatever model sits behind it.
    struct RecordingBackend {
        inner: FakeBackend,
        requests: Arc<Mutex<Vec<ExecutionRequest>>>,
    }

    #[async_trait]
    impl ExecutionBackend for RecordingBackend {
        fn descriptor(&self) -> BackendDescriptor {
            self.inner.descriptor()
        }

        fn capabilities(&self) -> BackendCapabilities {
            self.inner.capabilities()
        }

        async fn execute(
            &self,
            request: ExecutionRequest,
            sink: broadcast::Sender<ExecutionEvent>,
            cancel: CancellationToken,
        ) -> Result<ExecutionResult, ExecutionError> {
            self.requests.lock().unwrap().push(request.clone());
            self.inner.execute(request, sink, cancel).await
        }
    }

    struct QueueBackend {
        replies: Mutex<VecDeque<Value>>,
        requests: Arc<Mutex<Vec<ExecutionRequest>>>,
    }
    #[async_trait]
    impl ExecutionBackend for QueueBackend {
        fn descriptor(&self) -> BackendDescriptor {
            FakeBackend::new().descriptor()
        }
        fn capabilities(&self) -> BackendCapabilities {
            FakeBackend::new().capabilities()
        }
        async fn execute(
            &self,
            request: ExecutionRequest,
            sink: broadcast::Sender<ExecutionEvent>,
            cancel: CancellationToken,
        ) -> Result<ExecutionResult, ExecutionError> {
            self.requests.lock().unwrap().push(request.clone());
            let reply = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected model call");
            let request_id = request.request_id;
            let result = ExecutionResult {
                request_id,
                usage: ModelUsage::default(),
                cost: Cost::default(),
                finish_reason: "end_turn".into(),
            };
            FakeBackend::new()
                .with_events(vec![
                    ExecutionEvent::TextDelta {
                        request_id,
                        // A text reply is sent as the model writes it.
                        delta: match &reply {
                            Value::String(text) => text.clone(),
                            other => other.to_string(),
                        },
                    },
                    ExecutionEvent::Completed {
                        request_id,
                        result: result.clone(),
                    },
                ])
                .with_result(result)
                .execute(request, sink, cancel)
                .await
        }
    }

    #[tokio::test]
    async fn task_queue_repairs_and_resumes_without_repeating_accepted_tasks() {
        use rusty_agent_core::behavior::{ProfileRef, ProfileRegistry};
        use rusty_workflow_core::{InputBinding, OutputBinding, TaskQueueConfig};
        let built = json!({"status":"complete","summary":"implemented"});
        let reviewed = |id: &str| json!({"status":"complete","summary":"inspected actual code","criteria":[{"id":id,"evidence":"file.rs:12 implements behavior"}]});
        let requests = Arc::new(Mutex::new(Vec::new()));
        let parent = Arc::new(SessionRuntime::new(SessionId::new(), Arc::new(QueueBackend {
            requests: requests.clone(),
            replies: Mutex::new(vec![built.clone(), reviewed("C1"), built.clone(), json!({"status":"needs_repair","summary":"missing edge case","criteria":[]}), json!({"status":"blocked_user","summary":"access denied"}), built, reviewed("C2")].into()),
        }), Arc::new(FakeToolRegistry::new()), Arc::new(FakeWorkspace::new()), Arc::new(NoopSink)));
        let mut definition = default_orchestration_definition();
        definition.input_schema = None;
        definition.output_contract.schema = SchemaReference::Inline {
            name: "tasks".into(),
            schema: json!({"type":"object"}),
        };
        for n in &mut definition.nodes {
            if let OrchestrationNodeKind::Agent(config) = &mut n.kind {
                config.task_queue = Some(TaskQueueConfig {
                    plan_pointer: "/plan".into(),
                    review_profile: ProfileRef {
                        id: "rusty.default".into(),
                        revision: None,
                    },
                    review_instructions: "Inspect the task criteria.".into(),
                    task_planner: None,
                    max_repairs: 2,
                    on_task_failure: rusty_workflow_core::TaskFailurePolicy::Stop,
                    flows: Default::default(),
                });
                config.structured_output = StructuredOutputMode::HostValidated;
                n.output_schema = Some(definition.output_contract.schema.clone());
                n.input_bindings.push(InputBinding {
                    target: "plan".into(),
                    source: OutputBinding::RunInput {
                        pointer: "/plan".into(),
                    },
                });
            }
            if let OrchestrationNodeKind::Verify(config) = &mut n.kind {
                config.checks = vec![VerificationCheck::RequiredStatus {
                    pointer: "/report/status".into(),
                    equals: "implemented".into(),
                }];
            }
        }
        let runner = OrchestrationRunner::new(
            compiled(definition),
            Arc::new(
                IsolatedSessionAgentExecutor::new(parent)
                    .with_profiles(Arc::new(ProfileRegistry::new())),
            ),
        )
        .with_available_tools(Vec::<String>::new());
        let input = json!({"request":"two changes","plan":{"status":"ready","summary":"two tasks","requirements":[{"id":"R1","text":"both changes","criteria":[{"id":"C1","text":"first"},{"id":"C2","text":"second"}]}],"tasks":[{"id":"T1","instructions":"first","requirement_ids":["R1"],"criterion_ids":["C1"],"depends_on":[]},{"id":"T2","instructions":"second","requirement_ids":["R1"],"criterion_ids":["C2"],"depends_on":["T1"]}]}});
        let failed = runner
            .start(run_id("queue-first"), input)
            .unwrap()
            .wait()
            .await
            .unwrap();
        assert_eq!(
            failed.state.status,
            OrchestrationStatus::Failed,
            "{:?}",
            failed.result
        );
        let checkpoint = failed.state.steps[&node("execute")]
            .checkpoint
            .as_ref()
            .unwrap();
        assert_eq!(checkpoint["completed"].as_array().unwrap().len(), 1);
        assert_eq!(checkpoint["current"]["task_id"], "T2");
        let saved = serde_json::from_value(serde_json::to_value(&failed.state).unwrap()).unwrap();
        let continued = runner
            .retry_failed(
                saved,
                run_id("queue-resumed"),
                "environment fixed; continue".into(),
            )
            .unwrap()
            .wait()
            .await
            .unwrap();
        assert_eq!(
            continued.state.status,
            OrchestrationStatus::Completed,
            "{:?}",
            continued.result
        );
        assert_eq!(
            continued.result.output.as_ref().unwrap()["tasks"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let sent = requests.lock().unwrap();
        assert_eq!(
            sent.len(),
            7,
            "one task review, local repair, then resume only second task"
        );
        let session_ids: std::collections::HashSet<_> = sent.iter().map(|r| r.run_id).collect();
        assert_eq!(
            session_ids.len(),
            7,
            "every builder/reviewer has a fresh run"
        );
        assert!(prompt_of(&sent[4]).contains("missing edge case"));
        assert!(prompt_of(&sent[5]).contains("access denied"));
    }

    #[tokio::test]
    async fn a_review_that_repeats_after_an_empty_repair_keeps_the_work_and_stops() {
        use rusty_agent_core::behavior::{ProfileRef, ProfileRegistry};
        use rusty_workflow_core::{InputBinding, OutputBinding, TaskQueueConfig};
        // A real repository, so the queue can tell that the repair changed nothing.
        let folder = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(folder.path()).unwrap();
        std::fs::write(folder.path().join("a.txt"), "one\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("a.txt")).unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let me = git2::Signature::now("t", "t@t").unwrap();
        repo.commit(Some("HEAD"), &me, &me, "start", &tree, &[])
            .unwrap();
        let built = json!({"status":"complete","summary":"implemented"});
        let rejected = json!({"status":"needs_repair","summary":"the other repository must prove it first","criteria":[]});
        let requests = Arc::new(Mutex::new(Vec::new()));
        let parent = Arc::new(SessionRuntime::new(
            SessionId::new(),
            Arc::new(QueueBackend {
                requests: requests.clone(),
                replies: Mutex::new(vec![built.clone(), rejected.clone(), built, rejected].into()),
            }),
            Arc::new(FakeToolRegistry::new()),
            Arc::new(FakeWorkspace::new().with_root(folder.path())),
            Arc::new(NoopSink),
        ));
        let mut definition = default_orchestration_definition();
        definition.input_schema = None;
        for n in &mut definition.nodes {
            if let OrchestrationNodeKind::Agent(config) = &mut n.kind {
                config.task_queue = Some(TaskQueueConfig {
                    plan_pointer: "/plan".into(),
                    review_profile: ProfileRef {
                        id: "rusty.default".into(),
                        revision: None,
                    },
                    review_instructions: "Inspect the task criteria.".into(),
                    task_planner: None,
                    max_repairs: 2,
                    on_task_failure: rusty_workflow_core::TaskFailurePolicy::Stop,
                    flows: Default::default(),
                });
                config.structured_output = StructuredOutputMode::HostValidated;
                n.input_bindings.push(InputBinding {
                    target: "plan".into(),
                    source: OutputBinding::RunInput {
                        pointer: "/plan".into(),
                    },
                });
            }
        }
        let runner = OrchestrationRunner::new(
            compiled(definition),
            Arc::new(
                IsolatedSessionAgentExecutor::new(parent)
                    .with_profiles(Arc::new(ProfileRegistry::new())),
            ),
        )
        .with_available_tools(Vec::<String>::new());
        let input = json!({"request":"one change","plan":{"status":"ready","summary":"one task","requirements":[{"id":"R1","text":"the change","criteria":[{"id":"C1","text":"first"}]}],"tasks":[{"id":"T1","instructions":"first","requirement_ids":["R1"],"criterion_ids":["C1"],"depends_on":[]}]}});
        let failed = runner
            .start(run_id("queue-disagreement"), input)
            .unwrap()
            .wait()
            .await
            .unwrap();
        assert_eq!(failed.state.status, OrchestrationStatus::Failed);
        let checkpoint = failed.state.steps[&node("execute")]
            .checkpoint
            .as_ref()
            .unwrap();
        assert_eq!(checkpoint["current"]["kept"], true, "{checkpoint}");
        assert!(checkpoint["current"].get("undone").is_none());
        assert_eq!(
            requests.lock().unwrap().len(),
            4,
            "build, review, an empty repair, the same review: then stop"
        );
        let reviewer = prompt_of(&requests.lock().unwrap()[1]);
        assert!(reviewer.contains("Judge only workflow_input.task"));
    }

    #[tokio::test]
    async fn a_checkpoint_that_changed_nothing_tells_the_next_attempt_to_start_editing() {
        use rusty_agent_core::behavior::{ProfileRef, ProfileRegistry};
        use rusty_workflow_core::{InputBinding, OutputBinding, TaskQueueConfig};
        // A real repository, so the queue can tell that the attempt changed nothing.
        let folder = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(folder.path()).unwrap();
        std::fs::write(folder.path().join("a.txt"), "one\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("a.txt")).unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let me = git2::Signature::now("t", "t@t").unwrap();
        repo.commit(Some("HEAD"), &me, &me, "start", &tree, &[])
            .unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let parent = Arc::new(SessionRuntime::new(
            SessionId::new(),
            Arc::new(QueueBackend {
                requests: requests.clone(),
                replies: Mutex::new(vec![
                    json!({"status":"checkpoint","summary":"No files were changed. Blast radius: 192 files."}),
                    json!({"status":"complete","summary":"implemented"}),
                    json!({"status":"complete","summary":"inspected","criteria":[{"id":"C1","evidence":"a.txt:1"}]}),
                ].into()),
            }),
            Arc::new(FakeToolRegistry::new()),
            Arc::new(FakeWorkspace::new().with_root(folder.path())),
            Arc::new(NoopSink),
        ));
        let mut definition = default_orchestration_definition();
        definition.input_schema = None;
        definition.output_contract.schema = SchemaReference::Inline {
            name: "tasks".into(),
            schema: json!({"type":"object"}),
        };
        for n in &mut definition.nodes {
            if let OrchestrationNodeKind::Agent(config) = &mut n.kind {
                config.task_queue = Some(TaskQueueConfig {
                    plan_pointer: "/plan".into(),
                    review_profile: ProfileRef {
                        id: "rusty.default".into(),
                        revision: None,
                    },
                    review_instructions: "Inspect the task criteria.".into(),
                    task_planner: None,
                    max_repairs: 2,
                    on_task_failure: rusty_workflow_core::TaskFailurePolicy::Stop,
                    flows: Default::default(),
                });
                config.structured_output = StructuredOutputMode::HostValidated;
                n.output_schema = Some(definition.output_contract.schema.clone());
                n.input_bindings.push(InputBinding {
                    target: "plan".into(),
                    source: OutputBinding::RunInput {
                        pointer: "/plan".into(),
                    },
                });
            }
            if let OrchestrationNodeKind::Verify(config) = &mut n.kind {
                config.checks = vec![VerificationCheck::RequiredStatus {
                    pointer: "/report/status".into(),
                    equals: "implemented".into(),
                }];
            }
        }
        let runner = OrchestrationRunner::new(
            compiled(definition),
            Arc::new(
                IsolatedSessionAgentExecutor::new(parent)
                    .with_profiles(Arc::new(ProfileRegistry::new())),
            ),
        )
        .with_available_tools(Vec::<String>::new());
        let input = json!({"request":"one change","plan":{"status":"ready","summary":"one task","requirements":[{"id":"R1","text":"the change","criteria":[{"id":"C1","text":"first"}]}],"tasks":[{"id":"T1","instructions":"first","requirement_ids":["R1"],"criterion_ids":["C1"],"depends_on":[]}]}});
        let finished = runner
            .start(run_id("queue-empty-checkpoint"), input)
            .unwrap()
            .wait()
            .await
            .unwrap();
        assert_eq!(
            finished.state.status,
            OrchestrationStatus::Completed,
            "{:?}",
            finished.result
        );
        let sent = requests.lock().unwrap();
        assert_eq!(sent.len(), 3, "empty checkpoint, build, review");
        assert!(!prompt_of(&sent[0]).contains("the task was never tried"));
        assert!(prompt_of(&sent[1]).contains("the task was never tried"));
    }

    #[tokio::test]
    async fn a_task_planner_plans_each_task_once_and_its_plan_reaches_builder_and_reviewer() {
        use rusty_agent_core::behavior::{ProfileRef, ProfileRegistry};
        use rusty_workflow_core::{
            InputBinding, OutputBinding, TaskPlannerConfig, TaskQueueConfig,
        };
        let profile = || ProfileRef {
            id: "rusty.default".into(),
            revision: None,
        };
        let built = json!({"status":"complete","summary":"implemented"});
        let reviewed = |id: &str| json!({"status":"complete","summary":"inspected","criteria":[{"id":id,"evidence":"file.rs:12 implements it"}]});
        let requests = Arc::new(Mutex::new(Vec::new()));
        let parent = Arc::new(SessionRuntime::new(SessionId::new(), Arc::new(QueueBackend {
            requests: requests.clone(),
            replies: Mutex::new(vec![
                json!("STEP-PLAN-T1: edit parser.rs"),
                built.clone(),
                json!({"status":"needs_repair","summary":"edge case missing","criteria":[]}),
                built.clone(),
                reviewed("C1"),
                json!("STEP-PLAN-T2: edit lexer.rs"),
                built,
                reviewed("C2"),
            ].into()),
        }), Arc::new(FakeToolRegistry::new()), Arc::new(FakeWorkspace::new()), Arc::new(NoopSink)));
        let mut definition = default_orchestration_definition();
        definition.input_schema = None;
        definition.output_contract.schema = SchemaReference::Inline {
            name: "tasks".into(),
            schema: json!({"type":"object"}),
        };
        for n in &mut definition.nodes {
            if let OrchestrationNodeKind::Agent(config) = &mut n.kind {
                config.task_queue = Some(TaskQueueConfig {
                    plan_pointer: "/plan".into(),
                    review_profile: profile(),
                    review_instructions: "Inspect the task criteria.".into(),
                    task_planner: Some(TaskPlannerConfig {
                        profile: profile(),
                        instructions: "PLAN THIS TASK in detail.".into(),
                    }),
                    max_repairs: 2,
                    on_task_failure: rusty_workflow_core::TaskFailurePolicy::Stop,
                    flows: Default::default(),
                });
                config.structured_output = StructuredOutputMode::HostValidated;
                n.output_schema = Some(definition.output_contract.schema.clone());
                n.input_bindings.push(InputBinding {
                    target: "plan".into(),
                    source: OutputBinding::RunInput {
                        pointer: "/plan".into(),
                    },
                });
            }
            if let OrchestrationNodeKind::Verify(config) = &mut n.kind {
                config.checks = vec![VerificationCheck::RequiredStatus {
                    pointer: "/report/status".into(),
                    equals: "implemented".into(),
                }];
            }
        }
        let runner = OrchestrationRunner::new(
            compiled(definition),
            Arc::new(
                IsolatedSessionAgentExecutor::new(parent)
                    .with_profiles(Arc::new(ProfileRegistry::new())),
            ),
        )
        .with_available_tools(Vec::<String>::new());
        let input = json!({"request":"two changes","plan":{"status":"ready","summary":"two steps","requirements":[{"id":"R1","text":"both","criteria":[{"id":"C1","text":"first"},{"id":"C2","text":"second"}]}],"tasks":[{"id":"T1","instructions":"parser","requirement_ids":["R1"],"criterion_ids":["C1"],"depends_on":[]},{"id":"T2","instructions":"lexer","requirement_ids":["R1"],"criterion_ids":["C2"],"depends_on":["T1"]}]}});
        let finished = runner
            .start(run_id("planned-queue"), input)
            .unwrap()
            .wait()
            .await
            .unwrap();
        assert_eq!(
            finished.state.status,
            OrchestrationStatus::Completed,
            "{:?}",
            finished.result
        );
        let sent = requests.lock().unwrap();
        assert_eq!(
            sent.len(),
            8,
            "plan, build, review, repair, review per task"
        );
        assert!(prompt_of(&sent[0]).contains("PLAN THIS TASK"));
        for at in [1, 2, 3, 4] {
            assert!(
                prompt_of(&sent[at]).contains("STEP-PLAN-T1"),
                "request {at}"
            );
        }
        assert!(prompt_of(&sent[3]).contains("edge case missing"));
        assert!(prompt_of(&sent[5]).contains("PLAN THIS TASK"));
        assert!(!prompt_of(&sent[6]).contains("STEP-PLAN-T1"));
        assert!(prompt_of(&sent[6]).contains("STEP-PLAN-T2"));
        let checkpoint = finished.state.steps[&node("execute")]
            .checkpoint
            .as_ref()
            .unwrap();
        assert!(checkpoint.get("step_plan").is_none(), "{checkpoint}");
    }

    #[tokio::test]
    async fn a_task_whose_repairs_run_out_is_split_and_built_in_steps() {
        use rusty_agent_core::behavior::{ProfileRef, ProfileRegistry};
        use rusty_workflow_core::{
            InputBinding, OutputBinding, TaskPlannerConfig, TaskQueueConfig,
        };
        let profile = || ProfileRef {
            id: "rusty.default".into(),
            revision: None,
        };
        let unfinished = json!({"status":"needs_repair","summary":"29 type errors left"});
        let step_done = json!({"status":"complete","summary":"step done, typecheck passes"});
        let requests = Arc::new(Mutex::new(Vec::new()));
        let parent = Arc::new(SessionRuntime::new(SessionId::new(), Arc::new(QueueBackend {
            requests: requests.clone(),
            replies: Mutex::new(vec![
                json!("STEP-PLAN-T1: everything at once"),
                unfinished.clone(),
                unfinished.clone(),
                unfinished,
                json!("### S1 — Wire the registry\nChange useAgentTab.ts and its callers.\n### S2 — Send from the owning chat\nEdit sendMessage.ts."),
                step_done.clone(),
                step_done,
                json!({"status":"complete","summary":"inspected","criteria":[{"id":"C1","evidence":"sendMessage.ts:40 keeps the chat"}]}),
            ].into()),
        }), Arc::new(FakeToolRegistry::new()), Arc::new(FakeWorkspace::new()), Arc::new(NoopSink)));
        let mut definition = default_orchestration_definition();
        definition.input_schema = None;
        definition.output_contract.schema = SchemaReference::Inline {
            name: "tasks".into(),
            schema: json!({"type":"object"}),
        };
        for n in &mut definition.nodes {
            if let OrchestrationNodeKind::Agent(config) = &mut n.kind {
                config.task_queue = Some(TaskQueueConfig {
                    plan_pointer: "/plan".into(),
                    review_profile: profile(),
                    review_instructions: "Inspect the task criteria.".into(),
                    task_planner: Some(TaskPlannerConfig {
                        profile: profile(),
                        instructions: "PLAN THIS TASK in detail.".into(),
                    }),
                    max_repairs: 2,
                    on_task_failure: rusty_workflow_core::TaskFailurePolicy::Stop,
                    flows: Default::default(),
                });
                config.structured_output = StructuredOutputMode::HostValidated;
                n.output_schema = Some(definition.output_contract.schema.clone());
                n.input_bindings.push(InputBinding {
                    target: "plan".into(),
                    source: OutputBinding::RunInput {
                        pointer: "/plan".into(),
                    },
                });
            }
            if let OrchestrationNodeKind::Verify(config) = &mut n.kind {
                config.checks = vec![VerificationCheck::RequiredStatus {
                    pointer: "/report/status".into(),
                    equals: "implemented".into(),
                }];
            }
        }
        let runner = OrchestrationRunner::new(
            compiled(definition),
            Arc::new(
                IsolatedSessionAgentExecutor::new(parent)
                    .with_profiles(Arc::new(ProfileRegistry::new())),
            ),
        )
        .with_available_tools(Vec::<String>::new());
        let input = json!({"request":"multi chat","plan":{"status":"ready","summary":"one big task","requirements":[{"id":"R1","text":"keep the chat","criteria":[{"id":"C1","text":"send keeps its chat"}]}],"tasks":[{"id":"T1","instructions":"integrate everything","requirement_ids":["R1"],"criterion_ids":["C1"],"depends_on":[]}]}});
        let finished = runner
            .start(run_id("split-queue"), input)
            .unwrap()
            .wait()
            .await
            .unwrap();
        assert_eq!(
            finished.state.status,
            OrchestrationStatus::Completed,
            "{:?}",
            finished.result
        );
        let sent = requests.lock().unwrap();
        assert_eq!(sent.len(), 8, "plan, 3 builds, split, 2 steps, review");
        assert!(prompt_of(&sent[4]).contains("split the task into smaller steps"));
        assert!(prompt_of(&sent[4]).contains("29 type errors left"));
        assert!(prompt_of(&sent[5]).contains("Do only step 1 now"));
        assert!(prompt_of(&sent[6]).contains("Do only step 2 now"));
        assert!(prompt_of(&sent[7]).contains("Built in 2 steps"));
        let checkpoint = finished.state.steps[&node("execute")]
            .checkpoint
            .as_ref()
            .unwrap();
        assert!(checkpoint.get("split").is_none(), "{checkpoint}");
        assert_eq!(checkpoint["completed"][0]["task_id"], "T1");
    }

    /// Runs one task T1 through a queue whose planner gives `replies` first,
    /// and returns the finished run and the requests sent.
    async fn planned_queue_run(
        name: &str,
        replies: Vec<Value>,
    ) -> (
        rusty_workflow_core::OrchestrationRunState,
        Vec<ExecutionRequest>,
        String,
    ) {
        use rusty_agent_core::behavior::{ProfileRef, ProfileRegistry};
        use rusty_workflow_core::{
            InputBinding, OutputBinding, TaskPlannerConfig, TaskQueueConfig,
        };
        let profile = || ProfileRef {
            id: "rusty.default".into(),
            revision: None,
        };
        let requests = Arc::new(Mutex::new(Vec::new()));
        let parent = Arc::new(SessionRuntime::new(
            SessionId::new(),
            Arc::new(QueueBackend {
                requests: requests.clone(),
                replies: Mutex::new(replies.into()),
            }),
            Arc::new(FakeToolRegistry::new()),
            Arc::new(FakeWorkspace::new()),
            Arc::new(NoopSink),
        ));
        let mut definition = default_orchestration_definition();
        definition.input_schema = None;
        definition.output_contract.schema = SchemaReference::Inline {
            name: "tasks".into(),
            schema: json!({"type":"object"}),
        };
        for n in &mut definition.nodes {
            if let OrchestrationNodeKind::Agent(config) = &mut n.kind {
                config.task_queue = Some(TaskQueueConfig {
                    plan_pointer: "/plan".into(),
                    review_profile: profile(),
                    review_instructions: "Inspect the task criteria.".into(),
                    task_planner: Some(TaskPlannerConfig {
                        profile: profile(),
                        instructions: "PLAN THIS TASK in detail.".into(),
                    }),
                    max_repairs: 2,
                    on_task_failure: rusty_workflow_core::TaskFailurePolicy::Stop,
                    flows: Default::default(),
                });
                config.structured_output = StructuredOutputMode::HostValidated;
                n.output_schema = Some(definition.output_contract.schema.clone());
                n.input_bindings.push(InputBinding {
                    target: "plan".into(),
                    source: OutputBinding::RunInput {
                        pointer: "/plan".into(),
                    },
                });
            }
            if let OrchestrationNodeKind::Verify(config) = &mut n.kind {
                config.checks = vec![VerificationCheck::RequiredStatus {
                    pointer: "/report/status".into(),
                    equals: "implemented".into(),
                }];
            }
        }
        let runner = OrchestrationRunner::new(
            compiled(definition),
            Arc::new(
                IsolatedSessionAgentExecutor::new(parent)
                    .with_profiles(Arc::new(ProfileRegistry::new())),
            ),
        )
        .with_available_tools(Vec::<String>::new());
        let input = json!({"request":"route binding","plan":{"status":"ready","summary":"one task","requirements":[{"id":"R1","text":"bind","criteria":[{"id":"C1","text":"bound"}]}],"tasks":[{"id":"T1","instructions":"bind the route","requirement_ids":["R1"],"criterion_ids":["C1"],"depends_on":[]}]}});
        let finished = runner
            .start(run_id(name), input)
            .unwrap()
            .wait()
            .await
            .unwrap();
        let result = format!("{:?}", finished.result);
        let sent = requests.lock().unwrap().clone();
        (finished.state, sent, result)
    }

    #[tokio::test]
    async fn a_planner_that_finds_the_task_too_big_splits_it_before_any_build() {
        let step_done = json!({"status":"complete","summary":"step done"});
        let (state, sent, result) = planned_queue_run(
            "upfront-split",
            vec![
                json!("Six files: too big.\n## Split\n### S1 — Add the field\nbackend.rs\n### S2 — Assign ordinals\nagent_runner.rs"),
                step_done.clone(),
                step_done,
                json!({"status":"complete","summary":"inspected","criteria":[{"id":"C1","evidence":"agent_runner.rs:40"}]}),
            ],
        )
        .await;
        assert_eq!(state.status, OrchestrationStatus::Completed, "{result}");
        assert_eq!(sent.len(), 4, "plan with split, 2 steps, review");
        assert!(prompt_of(&sent[0]).contains("## Design gap"));
        assert!(prompt_of(&sent[1]).contains("Do only step 1 now"));
        assert!(prompt_of(&sent[2]).contains("Do only step 2 now"));
    }

    #[tokio::test]
    async fn a_step_that_gets_stuck_is_planned_again_instead_of_built_again() {
        let (state, sent, result) = planned_queue_run(
            "replan-stuck-step",
            vec![
                json!("Too big.\n## Split\n### S1 — Add the field\nbackend.rs\n### S2 — Publish at dispatch\nagent_runner.rs"),
                json!({"status":"complete","summary":"step done"}),
                json!({"status":"checkpoint","summary":"The change breaks session_runtime/tests.rs, which this step does not name."}),
                json!("### S2 — Publish at dispatch and update the event-order test\nagent_runner.rs, session_runtime/tests.rs"),
                json!({"status":"complete","summary":"step done"}),
                json!({"status":"complete","summary":"inspected","criteria":[{"id":"C1","evidence":"agent_runner.rs:40"}]}),
            ],
        )
        .await;
        assert_eq!(state.status, OrchestrationStatus::Completed, "{result}");
        assert_eq!(sent.len(), 6, "split, S1, stuck S2, replan, new S2, review");
        let replan = prompt_of(&sent[3]);
        assert!(replan.contains("got stuck on one of them"), "{replan}");
        assert!(
            replan.contains("does not name"),
            "the builder's account reaches the planner"
        );
        let rebuilt = prompt_of(&sent[4]);
        assert!(rebuilt.contains("Do only step 2 now"));
        assert!(rebuilt.contains("update the event-order test"), "{rebuilt}");
    }

    #[tokio::test]
    async fn a_planner_that_finds_a_design_gap_stops_the_task_before_any_build() {
        let (state, sent, result) = planned_queue_run(
            "design-gap",
            vec![json!(
                "## Design gap\nWhere does `routeId` come from? Recommended: the IDE launch."
            )],
        )
        .await;
        assert_eq!(state.status, OrchestrationStatus::Failed);
        assert_eq!(sent.len(), 1, "only the planner ran");
        assert!(
            result.contains("Where does `routeId` come from?"),
            "{result}"
        );
        assert!(
            !result.contains("[design gap]"),
            "the marker is internal: {result}"
        );
    }

    /// Runs the default workflow with its agent step in `mode`, against a
    /// backend that advertises native structured output, and returns the
    /// model requests the step made.
    async fn requests_sent(mode: StructuredOutputMode) -> Vec<ExecutionRequest> {
        let request_id = RequestId::new();
        let result = ExecutionResult {
            request_id,
            usage: ModelUsage::default(),
            cost: Cost::default(),
            finish_reason: "end_turn".into(),
        };
        let inner = FakeBackend::new()
            .with_events(vec![
                ExecutionEvent::TextDelta {
                    request_id,
                    delta: if mode == StructuredOutputMode::Text {
                        "A plain message with {invalid JSON}.".into()
                    } else {
                        report("completed").to_string()
                    },
                },
                ExecutionEvent::Completed {
                    request_id,
                    result: result.clone(),
                },
            ])
            .with_result(result);
        assert!(
            inner.capabilities().structured_output,
            "this test is about backends that advertise native structured output"
        );
        let requests = Arc::new(Mutex::new(Vec::new()));
        let parent = Arc::new(SessionRuntime::new(
            SessionId::new(),
            Arc::new(RecordingBackend {
                inner,
                requests: requests.clone(),
            }),
            Arc::new(FakeToolRegistry::new()),
            Arc::new(FakeWorkspace::new()),
            Arc::new(NoopSink),
        ));

        let mut definition = default_orchestration_definition();
        for node in &mut definition.nodes {
            if let OrchestrationNodeKind::Agent(config) = &mut node.kind {
                config.structured_output = mode;
                if mode == StructuredOutputMode::Text {
                    node.output_schema = None;
                }
            }
            if mode == StructuredOutputMode::Text {
                if let OrchestrationNodeKind::Verify(config) = &mut node.kind {
                    config.checks.clear();
                    config.checks.push(VerificationCheck::ArtifactExists {
                        pointer: "/report".into(),
                    });
                }
            }
        }
        if mode == StructuredOutputMode::Text {
            definition.output_contract.schema = SchemaReference::Inline {
                name: "text".into(),
                schema: json!({"type": "string"}),
            };
        }
        let handle = OrchestrationRunner::new(
            compiled(definition),
            Arc::new(IsolatedSessionAgentExecutor::new(parent)),
        )
        .with_available_tools(Vec::<String>::new())
        .start(run_id("modes"), input())
        .unwrap();
        let output = handle.wait().await.unwrap();
        assert_eq!(
            output.result.status,
            OrchestrationOutcome::Completed,
            "{:?}",
            output.result
        );
        let sent = requests.lock().unwrap().clone();
        assert!(!sent.is_empty(), "the step made a model request");
        sent
    }

    fn prompt_of(request: &ExecutionRequest) -> String {
        serde_json::to_string(&request.messages).unwrap()
    }

    /// Answers each model turn with the next scripted reply: a tool call, or
    /// a final text.
    enum Turn {
        Tool(&'static str, Value),
        Text(&'static str),
    }

    struct ScriptBackend {
        turns: Mutex<VecDeque<Turn>>,
        requests: Arc<Mutex<Vec<ExecutionRequest>>>,
    }

    #[async_trait]
    impl ExecutionBackend for ScriptBackend {
        fn descriptor(&self) -> BackendDescriptor {
            FakeBackend::new().descriptor()
        }
        fn capabilities(&self) -> BackendCapabilities {
            FakeBackend::new().capabilities()
        }
        async fn execute(
            &self,
            request: ExecutionRequest,
            sink: broadcast::Sender<ExecutionEvent>,
            cancel: CancellationToken,
        ) -> Result<ExecutionResult, ExecutionError> {
            self.requests.lock().unwrap().push(request.clone());
            let turn = self
                .turns
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected model call");
            let request_id = request.request_id;
            let (event, finish) = match turn {
                Turn::Tool(name, arguments) => (
                    ExecutionEvent::ToolCallRequested {
                        request_id,
                        call: rusty_protocol::tools::ToolCall {
                            id: rusty_protocol::ids::ToolCallId::new(),
                            name: name.into(),
                            arguments,
                        },
                    },
                    "tool_use",
                ),
                Turn::Text(text) => (
                    ExecutionEvent::TextDelta {
                        request_id,
                        delta: text.into(),
                    },
                    "end_turn",
                ),
            };
            let result = ExecutionResult {
                request_id,
                usage: ModelUsage::default(),
                cost: Cost::default(),
                finish_reason: finish.into(),
            };
            FakeBackend::new()
                .with_events(vec![
                    event,
                    ExecutionEvent::Completed {
                        request_id,
                        result: result.clone(),
                    },
                ])
                .with_result(result)
                .execute(request, sink, cancel)
                .await
        }
    }

    /// A step that may read can send a question to a research step; the
    /// findings come back as the tool's result, and the research runs with
    /// the asking step's read tools only.
    #[tokio::test]
    async fn a_step_that_may_read_can_ask_for_research_and_gets_the_findings() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let backend = ScriptBackend {
            turns: Mutex::new(VecDeque::from([
                Turn::Tool(
                    "request_research",
                    json!({ "question": "Where are sessions stored?", "why": "to fix logout" }),
                ),
                Turn::Text("Fixed logout; sessions live in store.rs."),
            ])),
            requests: requests.clone(),
        };
        let parent = Arc::new(SessionRuntime::new(
            SessionId::new(),
            Arc::new(backend),
            Arc::new(FakeToolRegistry::new()),
            Arc::new(FakeWorkspace::new()),
            Arc::new(NoopSink),
        ));
        let flows = Arc::new(StubFlows {
            outcome: Ok(json!("## Answer\nIn src/store.rs:42.")),
            requests: Mutex::new(Vec::new()),
        });

        let mut definition = default_orchestration_definition();
        for node in &mut definition.nodes {
            if let OrchestrationNodeKind::Agent(config) = &mut node.kind {
                config.structured_output = StructuredOutputMode::Text;
                config.tools = ToolScope::AllowList(vec!["read_file".into(), "fs.edit".into()]);
                node.output_schema = None;
            }
            if let OrchestrationNodeKind::Verify(config) = &mut node.kind {
                config.checks = vec![VerificationCheck::ArtifactExists {
                    pointer: "/report".into(),
                }];
            }
        }
        definition.output_contract.schema = SchemaReference::Inline {
            name: "text".into(),
            schema: json!({"type": "string"}),
        };
        let output = OrchestrationRunner::new(
            compiled(definition),
            Arc::new(IsolatedSessionAgentExecutor::new(parent).with_subflows(flows.clone())),
        )
        .with_available_tools(["read_file".to_string(), "fs.edit".to_string()])
        .run(run_id("research"), input(), CancellationToken::new())
        .await
        .unwrap();

        assert_eq!(
            output.result.status,
            OrchestrationOutcome::Completed,
            "{:?}",
            output.result
        );
        let asked = flows.requests.lock().unwrap().clone();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].node_id, node("execute.research1"));
        assert_eq!(asked[0].input["question"], "Where are sessions stored?");
        assert_eq!(asked[0].input["why"], "to fix logout");
        match &asked[0].target {
            rusty_workflow_core::SubflowTarget::Step { tools, .. } => {
                // Reading (and what reading admits), never the step's edit tool.
                assert_eq!(
                    tools,
                    &ToolScope::AllowList(vec![
                        "read_file".into(),
                        "project_info".into(),
                        "repo_context".into(),
                        "repo_wiki".into()
                    ])
                )
            }
            other => panic!("research runs as a step: {other:?}"),
        }
        let sent = requests.lock().unwrap().clone();
        assert!(
            prompt_of(&sent[0]).contains("call request_research"),
            "the step is told it can ask"
        );
        assert!(
            prompt_of(&sent[0])
                .contains("either act on it or say in your reply why it does not apply"),
            "and that each defect the research reports must be answered for"
        );
        assert!(
            sent[0]
                .tools
                .iter()
                .any(|tool| tool.name == "request_research"),
            "the tool is offered"
        );
        assert!(
            prompt_of(&sent[1]).contains("In src/store.rs:42."),
            "the findings come back as the tool result"
        );
        let actions = &output.state.steps[&node("execute")].attempts[0]
            .details
            .actions;
        assert_eq!(actions.research, vec!["Where are sessions stored?"]);
    }

    /// The research step itself may read but never asks for research: each
    /// research step could otherwise start another, nesting until the first
    /// call's timeout cancelled them all.
    #[tokio::test]
    async fn a_research_step_cannot_ask_for_research() {
        let session = |turns: Vec<Turn>, requests: &Arc<Mutex<Vec<ExecutionRequest>>>| {
            Arc::new(SessionRuntime::new(
                SessionId::new(),
                Arc::new(ScriptBackend {
                    turns: Mutex::new(VecDeque::from(turns)),
                    requests: requests.clone(),
                }),
                Arc::new(FakeToolRegistry::new()),
                Arc::new(FakeWorkspace::new()),
                Arc::new(NoopSink),
            ))
        };
        let stub_flows = || {
            Arc::new(StubFlows {
                outcome: Ok(json!("## Answer\nIn src/store.rs:42.")),
                requests: Mutex::new(Vec::new()),
            })
        };

        // A step asks, so the research target is the one the executor builds.
        let asking = Arc::new(Mutex::new(Vec::new()));
        let flows = stub_flows();
        let mut definition = default_orchestration_definition();
        for node in &mut definition.nodes {
            if let OrchestrationNodeKind::Agent(config) = &mut node.kind {
                config.structured_output = StructuredOutputMode::Text;
                config.tools = ToolScope::AllowList(vec!["read_file".into()]);
                node.output_schema = None;
            }
            if let OrchestrationNodeKind::Verify(config) = &mut node.kind {
                config.checks = vec![VerificationCheck::ArtifactExists {
                    pointer: "/report".into(),
                }];
            }
        }
        definition.output_contract.schema = SchemaReference::Inline {
            name: "text".into(),
            schema: json!({"type": "string"}),
        };
        OrchestrationRunner::new(
            compiled(definition),
            Arc::new(
                IsolatedSessionAgentExecutor::new(session(
                    vec![
                        Turn::Tool(
                            "request_research",
                            json!({ "question": "Where are sessions stored?" }),
                        ),
                        Turn::Text("Done."),
                    ],
                    &asking,
                ))
                .with_subflows(flows.clone()),
            ),
        )
        .with_available_tools(["read_file".to_string()])
        .run(run_id("asking"), input(), CancellationToken::new())
        .await
        .unwrap();
        let asked = flows.requests.lock().unwrap().remove(0);
        let ToolScope::AllowList(research_tools) = (match &asked.target {
            rusty_workflow_core::SubflowTarget::Step { tools, .. } => tools.clone(),
            other => panic!("research runs as a step: {other:?}"),
        }) else {
            panic!("research runs with an allow-list")
        };
        assert!(research_tools.iter().any(|tool| tool == "read_file"));

        // Run that research step: it may read, yet is not offered research.
        let researching = Arc::new(Mutex::new(Vec::new()));
        let nested = stub_flows();
        let inputs: Vec<String> = asked.input.as_object().unwrap().keys().cloned().collect();
        let research = asked
            .target
            .step_definition(&asked.node_id, &inputs)
            .expect("a step target has a definition");
        let output = OrchestrationRunner::new(
            compiled(research),
            Arc::new(
                IsolatedSessionAgentExecutor::new(session(
                    vec![Turn::Text("## Answer\nIn src/store.rs:42.")],
                    &researching,
                ))
                .with_subflows(nested.clone()),
            ),
        )
        .with_available_tools(research_tools)
        .run(
            run_id("research"),
            asked.input.clone(),
            CancellationToken::new(),
        )
        .await
        .unwrap();

        assert_eq!(
            output.result.status,
            OrchestrationOutcome::Completed,
            "{:?}",
            output.result
        );
        let sent = researching.lock().unwrap().clone();
        assert!(
            !sent[0]
                .tools
                .iter()
                .any(|tool| tool.name == "request_research"),
            "the research step is not offered request_research"
        );
        assert!(
            !prompt_of(&sent[0]).contains("call request_research"),
            "the research step is not told it can ask"
        );
        assert!(
            prompt_of(&sent[0]).contains("repo_symbol for the body of one function"),
            "the research step asks the repository index before opening whole files"
        );
        assert!(nested.requests.lock().unwrap().is_empty());
    }

    /// A native schema rides on every request of a step, tool-calling turns
    /// included. Some models reject that outright ("function calling with a
    /// response mime type is unsupported" on Gemini), and some providers
    /// reject a schema they judge too large, so a workflow must be able to
    /// keep the schema out of the request and have the host validate instead.
    #[tokio::test]
    async fn host_validated_steps_never_send_a_native_schema() {
        for request in requests_sent(StructuredOutputMode::HostValidated).await {
            assert_eq!(request.params.response_format, None);
            let prompt = prompt_of(&request);
            assert!(
                prompt.contains("plain Markdown, not JSON") && !prompt.contains("JSON Schema"),
                "the reply layout travels in the prompt instead: {prompt}"
            );
        }
    }

    #[tokio::test]
    async fn text_steps_never_send_or_request_a_schema_even_if_supported() {
        for request in requests_sent(StructuredOutputMode::Text).await {
            assert_eq!(request.params.response_format, None);
            let prompt = prompt_of(&request);
            assert!(!prompt.contains("JSON Schema"));
            assert!(prompt.contains("ordinary text or Markdown"));
        }
    }

    /// Object schemas are answered in Markdown, so even a backend with
    /// native structured output is not asked for JSON.
    #[tokio::test]
    async fn fallback_steps_ask_for_markdown_even_when_the_backend_has_native_schemas() {
        for request in requests_sent(StructuredOutputMode::HostValidatedFallback).await {
            assert_eq!(request.params.response_format, None);
            assert!(prompt_of(&request).contains("plain Markdown, not JSON"));
        }
    }

    /// The default flow running a two-task plan from the run input as a
    /// task queue with `policy`, answered by `replies` in order.
    fn queue_runner(
        replies: Vec<Value>,
        policy: rusty_workflow_core::TaskFailurePolicy,
    ) -> (OrchestrationRunner, Arc<Mutex<Vec<ExecutionRequest>>>) {
        queue_runner_with(replies, policy, Default::default(), None)
    }

    fn queue_runner_with(
        replies: Vec<Value>,
        policy: rusty_workflow_core::TaskFailurePolicy,
        flows: std::collections::BTreeMap<String, rusty_workflow_core::SubflowTarget>,
        subflows: Option<Arc<dyn SubflowExecutor>>,
    ) -> (OrchestrationRunner, Arc<Mutex<Vec<ExecutionRequest>>>) {
        queue_runner_for(queue_definition(policy, flows), replies, subflows)
    }

    fn queue_definition(
        policy: rusty_workflow_core::TaskFailurePolicy,
        flows: std::collections::BTreeMap<String, rusty_workflow_core::SubflowTarget>,
    ) -> OrchestrationDefinition {
        use rusty_agent_core::behavior::ProfileRef;
        use rusty_workflow_core::{InputBinding, OutputBinding, TaskQueueConfig};
        let mut definition = default_orchestration_definition();
        definition.input_schema = None;
        definition.output_contract.schema = SchemaReference::Inline {
            name: "tasks".into(),
            schema: json!({"type":"object"}),
        };
        for n in &mut definition.nodes {
            if let OrchestrationNodeKind::Agent(config) = &mut n.kind {
                config.task_queue = Some(TaskQueueConfig {
                    plan_pointer: "/plan".into(),
                    review_profile: ProfileRef {
                        id: "rusty.default".into(),
                        revision: None,
                    },
                    review_instructions: "Inspect the task criteria.".into(),
                    task_planner: None,
                    max_repairs: 0,
                    on_task_failure: policy,
                    flows: flows.clone(),
                });
                n.input_bindings.push(InputBinding {
                    target: "plan".into(),
                    source: OutputBinding::RunInput {
                        pointer: "/plan".into(),
                    },
                });
            }
            if let OrchestrationNodeKind::Verify(config) = &mut n.kind {
                config.checks = vec![VerificationCheck::RequiredStatus {
                    pointer: "/report/status".into(),
                    equals: "implemented".into(),
                }];
            }
        }
        definition
    }

    fn queue_runner_for(
        definition: OrchestrationDefinition,
        replies: Vec<Value>,
        subflows: Option<Arc<dyn SubflowExecutor>>,
    ) -> (OrchestrationRunner, Arc<Mutex<Vec<ExecutionRequest>>>) {
        use rusty_agent_core::behavior::ProfileRegistry;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let parent = Arc::new(SessionRuntime::new(
            SessionId::new(),
            Arc::new(QueueBackend {
                requests: requests.clone(),
                replies: Mutex::new(replies.into()),
            }),
            Arc::new(FakeToolRegistry::new()),
            Arc::new(FakeWorkspace::new()),
            Arc::new(NoopSink),
        ));
        let mut executor = IsolatedSessionAgentExecutor::new(parent)
            .with_profiles(Arc::new(ProfileRegistry::new()));
        if let Some(subflows) = subflows {
            executor = executor.with_subflows(subflows);
        }
        let runner = OrchestrationRunner::new(compiled(definition), Arc::new(executor))
            .with_available_tools(Vec::<String>::new());
        (runner, requests)
    }

    /// Answers every flow a task asks for with `outcome`, and keeps the requests.
    struct StubFlows {
        outcome: Result<Value, AgentExecutionError>,
        requests: Mutex<Vec<SubflowRequest>>,
    }

    #[async_trait]
    impl SubflowExecutor for StubFlows {
        async fn execute(
            &self,
            request: SubflowRequest,
            _: &mut StepContext,
        ) -> Result<Value, AgentExecutionError> {
            self.requests.lock().unwrap().push(request);
            self.outcome.clone()
        }
    }

    fn research_flow() -> std::collections::BTreeMap<String, rusty_workflow_core::SubflowTarget> {
        [(
            "research".to_owned(),
            rusty_workflow_core::SubflowTarget::Flow {
                id: "team.research".into(),
                revision: None,
            },
        )]
        .into()
    }

    fn plan_with_flow(flow: &str) -> Value {
        let mut plan = two_tasks();
        plan["plan"]["tasks"][0]["flow"] = json!(flow);
        plan
    }

    #[tokio::test]
    async fn a_task_that_names_a_flow_runs_it_instead_of_building() {
        let stub = Arc::new(StubFlows {
            outcome: Ok(json!("found: sessions live in store.rs")),
            requests: Mutex::default(),
        });
        // Only task 2 is built and reviewed.
        let (runner, requests) = queue_runner_with(
            vec![built(), reviewed("C2")],
            rusty_workflow_core::TaskFailurePolicy::Ask,
            research_flow(),
            Some(stub.clone()),
        );
        let output = runner
            .run(
                run_id("queue-flow"),
                plan_with_flow("research"),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            output.state.status,
            OrchestrationStatus::Completed,
            "{:?}",
            output.result
        );
        assert_eq!(
            requests.lock().unwrap().len(),
            2,
            "no builder or reviewer for task 1"
        );
        let flows = stub.requests.lock().unwrap();
        assert_eq!(flows.len(), 1);
        assert_eq!(flows[0].node_id.as_str(), "execute.T1");
        assert_eq!(flows[0].input["task"]["id"], "T1");
        assert_eq!(flows[0].input["request"], "two changes");
        assert_eq!(flows[0].depth, 1);
        let report = output.result.output.unwrap();
        assert_eq!(report["tasks"][0]["flow"], "research");
        assert_eq!(
            report["tasks"][0]["result"],
            "found: sessions live in store.rs"
        );
        assert_eq!(report["tasks"][1]["task_id"], "T2");
    }

    #[tokio::test]
    async fn a_failed_flow_is_a_failed_task() {
        let stub = Arc::new(StubFlows {
            outcome: Err(AgentExecutionError::new("subflow_failed", "no network")),
            requests: Mutex::default(),
        });
        let (runner, _) = queue_runner_with(
            vec![built(), reviewed("C2")],
            rusty_workflow_core::TaskFailurePolicy::Skip,
            research_flow(),
            Some(stub),
        );
        let output = runner
            .run(
                run_id("queue-flow-fail"),
                plan_with_flow("research"),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            output.state.status,
            OrchestrationStatus::Completed,
            "{:?}",
            output.result
        );
        let report = output.result.output.unwrap();
        assert_eq!(report["tasks"][0]["skipped"], true);
        assert!(report["tasks"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("no network"));
    }

    #[tokio::test]
    async fn a_task_naming_a_flow_the_step_does_not_offer_is_refused() {
        let (runner, requests) = queue_runner(vec![], rusty_workflow_core::TaskFailurePolicy::Ask);
        let output = runner
            .run(
                run_id("queue-unknown-flow"),
                plan_with_flow("deploy"),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(output.state.status, OrchestrationStatus::Failed);
        let error = output.result.error.unwrap();
        assert_eq!(error.code, "invalid_task_plan");
        assert!(
            error.message.contains("\"deploy\"") && error.message.contains("none"),
            "{}",
            error.message
        );
        assert!(requests.lock().unwrap().is_empty());
    }

    fn two_tasks() -> Value {
        json!({"request":"two changes","plan":{"status":"ready","summary":"two tasks","requirements":[{"id":"R1","text":"both changes","criteria":[{"id":"C1","text":"first"},{"id":"C2","text":"second"}]}],"tasks":[{"id":"T1","instructions":"first","requirement_ids":["R1"],"criterion_ids":["C1"],"depends_on":[]},{"id":"T2","instructions":"second","requirement_ids":["R1"],"criterion_ids":["C2"],"depends_on":["T1"]}]}})
    }

    /// Two tasks where the second does not build on the first.
    fn independent_tasks() -> Value {
        let mut input = two_tasks();
        input["plan"]["tasks"][1]["depends_on"] = json!([]);
        input
    }

    fn built() -> Value {
        json!({"status":"complete","summary":"implemented"})
    }

    fn reviewed(id: &str) -> Value {
        json!({"status":"complete","summary":"inspected","criteria":[{"id":id,"evidence":"file.rs:12"}]})
    }

    fn blocked() -> Value {
        json!({"status":"blocked_user","summary":"needs the staging API key"})
    }

    async fn task_question(handle: &OrchestrationHandle) -> rusty_workflow_core::InputRequest {
        let mut watch = handle.watch();
        wait_until(&mut watch, |state| {
            state.status == OrchestrationStatus::WaitingForInput
        })
        .await;
        handle.snapshot().steps[&node("execute")]
            .pending_input
            .clone()
            .expect("the queue asked")
    }

    fn answer(decision: &str, text: Option<&str>) -> rusty_workflow_core::InputResponse {
        rusty_workflow_core::InputResponse {
            decision: decision.into(),
            text: text.map(str::to_owned),
            by: rusty_workflow_core::Responder::User,
        }
    }

    #[tokio::test]
    async fn a_failed_task_asks_and_is_retried_with_the_users_guidance() {
        let (runner, requests) = queue_runner(
            vec![built(), reviewed("C1"), blocked(), built(), reviewed("C2")],
            rusty_workflow_core::TaskFailurePolicy::Ask,
        );
        let handle = runner.start(run_id("queue-ask"), two_tasks()).unwrap();
        let question = task_question(&handle).await;
        assert_eq!(question.kind, "task_failure");
        assert!(question.subject["problem"]
            .as_str()
            .unwrap()
            .contains("needs the staging API key"));
        assert_eq!(
            question.subject["design_gap"], false,
            "a failed build is not a design gap"
        );
        let offered: Vec<_> = question.decisions.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(
            offered,
            ["retry", "skip", "stop"],
            "the plan comes from the run input, so it cannot be revised"
        );
        handle
            .resolve_input(
                &question.id,
                answer("retry", Some("the key is in .env.staging")),
            )
            .await
            .unwrap();
        let output = handle.wait().await.unwrap();
        assert_eq!(
            output.state.status,
            OrchestrationStatus::Completed,
            "{:?}",
            output.result
        );
        let sent = requests.lock().unwrap();
        assert_eq!(sent.len(), 5);
        assert!(prompt_of(&sent[3]).contains("the key is in .env.staging"));
        assert!(!prompt_of(&sent[2]).contains("the key is in .env.staging"));
    }

    #[tokio::test]
    async fn a_skipped_task_is_recorded_and_the_queue_goes_on() {
        let (runner, _) = queue_runner(
            vec![blocked(), built(), reviewed("C2")],
            rusty_workflow_core::TaskFailurePolicy::Ask,
        );
        let handle = runner
            .start(run_id("queue-skip"), independent_tasks())
            .unwrap();
        let question = task_question(&handle).await;
        handle
            .resolve_input(&question.id, answer("skip", None))
            .await
            .unwrap();
        let output = handle.wait().await.unwrap();
        assert_eq!(
            output.state.status,
            OrchestrationStatus::Completed,
            "{:?}",
            output.result
        );
        let report = output.result.output.unwrap();
        assert_eq!(report["tasks"][0]["task_id"], "T1");
        assert_eq!(report["tasks"][0]["skipped"], true);
        assert_eq!(report["tasks"][1]["task_id"], "T2");
        assert!(report["summary"].as_str().unwrap().contains("1 skipped"));
    }

    #[tokio::test]
    async fn a_task_that_builds_on_a_skipped_task_is_skipped_without_a_build() {
        let (runner, requests) =
            queue_runner(vec![blocked()], rusty_workflow_core::TaskFailurePolicy::Ask);
        let handle = runner
            .start(run_id("queue-skip-dependent"), two_tasks())
            .unwrap();
        let question = task_question(&handle).await;
        handle
            .resolve_input(&question.id, answer("skip", None))
            .await
            .unwrap();
        let output = handle.wait().await.unwrap();
        assert_eq!(
            output.state.status,
            OrchestrationStatus::Completed,
            "{:?}",
            output.result
        );
        let report = output.result.output.unwrap();
        assert_eq!(report["tasks"][1]["task_id"], "T2");
        assert_eq!(report["tasks"][1]["skipped"], true);
        assert!(report["tasks"][1]["reason"]
            .as_str()
            .unwrap()
            .contains("builds on T1"));
        assert!(report["summary"].as_str().unwrap().contains("2 skipped"));
        // Only T1's build ran: T2 was neither built nor asked about.
        assert_eq!(requests.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn stopping_after_a_failed_task_keeps_the_accepted_ones() {
        let (runner, _) = queue_runner(
            vec![built(), reviewed("C1"), blocked()],
            rusty_workflow_core::TaskFailurePolicy::Ask,
        );
        let handle = runner.start(run_id("queue-stop"), two_tasks()).unwrap();
        let question = task_question(&handle).await;
        handle
            .resolve_input(&question.id, answer("stop", None))
            .await
            .unwrap();
        let output = handle.wait().await.unwrap();
        assert_eq!(output.state.status, OrchestrationStatus::Failed);
        assert_eq!(output.result.error.unwrap().code, "task_stopped");
        let checkpoint = output.state.steps[&node("execute")]
            .checkpoint
            .as_ref()
            .unwrap();
        assert_eq!(checkpoint["completed"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_skip_policy_skips_without_asking() {
        let (runner, _) = queue_runner(
            vec![blocked(), built(), reviewed("C2")],
            rusty_workflow_core::TaskFailurePolicy::Skip,
        );
        let output = runner
            .run(
                run_id("queue-auto-skip"),
                independent_tasks(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(
            output.state.status,
            OrchestrationStatus::Completed,
            "{:?}",
            output.result
        );
        assert!(!event_kinds(&output)
            .iter()
            .any(|event| matches!(event, OrchestrationEvent::InputRequested { .. })));
        assert_eq!(output.result.output.unwrap()["tasks"][0]["skipped"], true);
    }

    /// The user tries the finished work by hand and asks for changes: the
    /// accepted tasks stay, one repair task makes the changes, and the
    /// queue's result lists it so the steps after it can check it.
    #[tokio::test]
    async fn changes_the_user_asks_for_after_trying_the_result_run_as_a_repair_task() {
        let mut definition = queue_definition(
            rusty_workflow_core::TaskFailurePolicy::Ask,
            Default::default(),
        );
        definition.nodes.insert(
            3,
            serde_json::from_value(json!({
                "id": "confirm", "name": "Manual checks", "type": "approval",
                "config": {"subject": {"type": "node_output", "node_id": "execute", "pointer": ""}}
            }))
            .unwrap(),
        );
        for edge in &mut definition.edges {
            if edge.source == node("verify") {
                edge.target = node("confirm");
            }
        }
        definition.edges.push(
            serde_json::from_value(json!({"id": "confirm-output", "source": "confirm", "target": "output", "condition": "on_success"}))
                .unwrap(),
        );
        let (runner, requests) = queue_runner_for(
            definition,
            vec![
                built(),
                reviewed("C1"),
                built(),
                reviewed("C2"),
                json!({"status":"complete","summary":"the button now saves"}),
                json!({"status":"complete","summary":"inspected the fix","criteria":[]}),
            ],
            None,
        );
        let handle = runner.start(run_id("queue-confirm"), two_tasks()).unwrap();
        let mut watch = handle.watch();
        wait_until(&mut watch, |state| {
            state.status == OrchestrationStatus::WaitingForInput
        })
        .await;
        let question = handle.snapshot().steps[&node("confirm")]
            .pending_input
            .clone()
            .unwrap();
        handle
            .resolve_input(
                &question.id,
                answer("request_changes", Some("the save button does nothing")),
            )
            .await
            .unwrap();
        let mut watch = handle.watch();
        wait_until(&mut watch, |state| {
            state.steps[&node("confirm")].attempts.len() == 2
                && state.status == OrchestrationStatus::WaitingForInput
        })
        .await;
        let again = handle.snapshot().steps[&node("confirm")]
            .pending_input
            .clone()
            .unwrap();
        handle
            .resolve_input(&again.id, answer("approve", None))
            .await
            .unwrap();
        let output = handle.wait().await.unwrap();
        assert_eq!(
            output.state.status,
            OrchestrationStatus::Completed,
            "{:?}",
            output.result
        );
        let sent = requests.lock().unwrap();
        assert_eq!(sent.len(), 6, "two tasks, then one repair and its review");
        let repair = prompt_of(&sent[4]);
        assert!(repair.contains("the save button does nothing"), "{repair}");
        // The reviewer reviews the repair; it is not told to make changes itself.
        assert!(!prompt_of(&sent[5]).contains("asked for changes. Revise"));
        let report = output.result.output.unwrap();
        assert_eq!(report["tasks"].as_array().unwrap().len(), 2);
        assert_eq!(report["repairs"][0]["task_id"], "final-repair");
        assert!(report["repairs"][0]["instructions"]
            .as_str()
            .unwrap()
            .contains("the save button does nothing"));
        assert!(report["summary"]
            .as_str()
            .unwrap()
            .contains("1 repair task"));
    }
}

#[tokio::test]
async fn explicit_retry_preserves_plan_and_restarts_only_failed_build() {
    use rusty_workflow_core::{InputBinding, OutputBinding};
    let mut definition = default_orchestration_definition();
    let mut plan = definition
        .nodes
        .iter()
        .find(|n| n.id == node("execute"))
        .unwrap()
        .clone();
    plan.id = node("plan");
    plan.name = "Plan".into();
    definition.nodes.push(plan);
    definition.edges[0].target = node("plan");
    let mut edge = definition.edges[0].clone();
    edge.id = "plan-build".into();
    edge.source = node("plan");
    edge.target = node("execute");
    definition.edges.push(edge);
    definition
        .nodes
        .iter_mut()
        .find(|n| n.id == node("execute"))
        .unwrap()
        .input_bindings
        .push(InputBinding {
            target: "plan".into(),
            source: OutputBinding::NodeOutput {
                node_id: node("plan"),
                pointer: String::new(),
            },
        });
    let agent = ScriptedAgent::new(vec![
        ok(report("completed")),
        Behavior::Return(Err(AgentExecutionError::new("backend", "HTTP 400"))),
        ok(report("completed")),
    ]);
    let runner = OrchestrationRunner::new(compiled(definition), agent.clone())
        .with_available_tools(["fs.read".into(), "fs.edit".into()]);
    let failed = runner
        .run(run_id("first"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(failed.state.failed_step, Some(node("execute")));
    assert_eq!(failed.state.status, OrchestrationStatus::Failed);
    let saved_plan = failed.state.steps[&node("plan")].clone();
    // Round-trip through chat persistence before continuation.
    let checkpoint = serde_json::from_value(serde_json::to_value(&failed.state).unwrap()).unwrap();
    let continued = runner
        .retry_failed(checkpoint, run_id("continued"), "continue please".into())
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert_eq!(continued.state.status, OrchestrationStatus::Completed);
    assert_eq!(continued.state.steps[&node("plan")], saved_plan);
    assert_eq!(continued.state.input, Some(input()));
    let requests = agent.requests();
    assert_eq!(
        requests
            .iter()
            .map(|r| r.node_id.clone())
            .collect::<Vec<_>>(),
        vec![node("plan"), node("execute"), node("execute")]
    );
    assert_eq!(requests[2].attempt, 2);
    assert_eq!(requests[1].input, requests[2].input);
    assert!(requests[2]
        .feedback
        .iter()
        .any(|f| f.message.contains("continue please")));
}

#[tokio::test]
async fn explicit_retry_rejects_changed_definitions_and_successful_runs() {
    let agent = ScriptedAgent::new(vec![Behavior::Return(Err(AgentExecutionError::new(
        "backend", "failed",
    )))]);
    let original = runner(agent.clone());
    let failed = original
        .run(run_id("first"), input(), CancellationToken::new())
        .await
        .unwrap();
    let mut changed = default_orchestration_definition();
    changed.nodes[1].name = "different definition".into();
    let changed_runner = OrchestrationRunner::new(compiled(changed), agent.clone());
    assert!(changed_runner
        .retry_failed(failed.state.clone(), run_id("next"), "continue".into())
        .is_err());
    let mut completed = failed.state;
    completed.status = OrchestrationStatus::Completed;
    assert!(original
        .retry_failed(completed, run_id("next"), "continue".into())
        .is_err());
    assert_eq!(agent.requests().len(), 1);
}

#[tokio::test]
async fn live_usage_budget_stops_a_long_running_queue_step() {
    let mut definition = default_orchestration_definition();
    definition.policies.max_model_requests = Some(2);
    let runner = OrchestrationRunner::new(
        compiled(definition),
        ScriptedAgent::new(vec![Behavior::ExhaustUsage]),
    )
    .with_available_tools(Vec::<String>::new());
    let output = tokio::time::timeout(
        Duration::from_secs(2),
        runner.start(run_id("live-budget"), input()).unwrap().wait(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Failed);
    assert_eq!(
        output.result.error.unwrap().code,
        error_codes::BUDGET_EXHAUSTED
    );
}

#[test]
fn acceptance_rejects_missing_and_failed_requirements_but_not_renamed_ids() {
    let plan = json!({"requirements":[{"criteria":[{"id":"C1"},{"id":"C2"}]}]});
    let pass = json!({"id":"C1","status":"pass","evidence":"observed behavior"});
    let second = json!({"id":"C2","status":"pass","evidence":"regression test passed"});
    let coverage =
        |results: Value| super::steps::requirement_coverage(Some(&plan), Some(&results)).0;
    assert!(!coverage(json!([pass])));
    assert!(!coverage(json!([pass, pass])));
    assert!(!coverage(
        json!([pass,{"id":"C2","status":"fail","evidence":"defect"}])
    ));
    assert!(coverage(json!([pass, second])));
    // IDs are matched loosely, and results numbered another way answer in order.
    assert!(coverage(json!([
        {"id":"c-1","status":"pass","evidence":"observed behavior"},
        {"id":"C-2","status":"pass","evidence":"regression test passed"}
    ])));
    assert!(coverage(json!([
        {"id":"1","status":"pass","evidence":"observed behavior"},
        {"id":"2","status":"pass","evidence":"regression test passed"}
    ])));
    assert!(!coverage(json!([
        {"id":"1","status":"pass","evidence":"observed behavior"},
        {"id":"2","status":"fail","evidence":"defect"}
    ])));
}

// ---------------------------------------------------------------------------
// Approval
// ---------------------------------------------------------------------------

/// input → plan → approve (reviews the plan) → build → output.
fn approval_definition(approval: Value) -> OrchestrationDefinition {
    let mut config = json!({"subject": {"type": "node_output", "node_id": "plan", "pointer": ""}});
    for (key, value) in approval.as_object().unwrap() {
        config[key] = value.clone();
    }
    let text_agent = |id: &str, bindings: Value| {
        json!({"id": id, "name": id, "type": "agent",
            "config": {"instructions": format!("Do {id}"), "structured_output": "text"},
            "input_bindings": bindings,
            "retry": {"max_attempts": 2, "retry_on": ["backend_rate_limited"]}})
    };
    serde_json::from_value(json!({
        "schema_version": 1, "id": "approve.flow", "revision": 1, "name": "Approve",
        "nodes": [
            {"id": "input", "name": "Input", "type": "input", "config": {}},
            text_agent("plan", json!([{"target": "request", "source": {"type": "run_input", "pointer": "/request"}}])),
            {"id": "approve", "name": "Plan approval", "type": "approval", "config": config},
            text_agent("build", json!([
                {"target": "plan", "source": {"type": "node_output", "node_id": "plan", "pointer": ""}},
                {"target": "notes", "source": {"type": "node_output", "node_id": "approve", "pointer": "/notes"}}
            ])),
            {"id": "output", "name": "Output", "type": "output",
             "config": {"source": {"type": "node_output", "node_id": "build", "pointer": ""}, "strict": false}}
        ],
        "edges": [
            {"id": "e1", "source": "input", "target": "plan", "condition": "on_success"},
            {"id": "e2", "source": "plan", "target": "approve", "condition": "on_success"},
            {"id": "e3", "source": "approve", "target": "build", "condition": "on_success"},
            {"id": "e4", "source": "build", "target": "output", "condition": "on_success"}
        ]
    }))
    .expect("approval definition")
}

fn approval_runner(agent: Arc<ScriptedAgent>, approval: Value) -> OrchestrationRunner {
    OrchestrationRunner::new(compiled(approval_definition(approval)), agent)
        .with_available_tools(Vec::<String>::new())
}

fn answer(decision: &str, text: Option<&str>) -> InputResponse {
    InputResponse {
        decision: decision.into(),
        text: text.map(str::to_owned),
        by: Responder::User,
    }
}

async fn waiting_question(handle: &OrchestrationHandle) -> InputRequest {
    let mut watch = handle.watch();
    wait_until(&mut watch, |state| {
        state.status == OrchestrationStatus::WaitingForInput
    })
    .await;
    handle.snapshot().steps[&node("approve")]
        .pending_input
        .clone()
        .expect("the approval asked")
}

#[tokio::test]
async fn approval_waits_for_the_user_and_passes_their_notes_on() {
    let agent = ScriptedAgent::new(vec![ok(json!("plan v1")), ok(json!("built"))]);
    let handle = approval_runner(agent.clone(), json!({}))
        .start(run_id("approve-ok"), input())
        .unwrap();
    let question = waiting_question(&handle).await;
    assert_eq!(question.kind, "approval");
    assert_eq!(question.subject, json!("plan v1"));
    let offered: Vec<_> = question.decisions.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(offered, ["approve", "request_changes", "reject"]);
    assert_eq!(agent.requests().len(), 1, "build waits for the answer");

    handle
        .resolve_input(&question.id, answer("approve", Some("also add tests")))
        .await
        .unwrap();
    let output = handle.wait().await.unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    assert_eq!(output.result.output, Some(json!("built")));
    let approval = output.state.steps[&node("approve")]
        .output
        .as_ref()
        .unwrap();
    assert_eq!(approval["decision"], "approved");
    assert_eq!(approval["by"], "user");
    assert_eq!(agent.requests()[1].input["notes"], "also add tests");
    let kinds = event_kinds(&output);
    assert!(kinds
        .iter()
        .any(|event| matches!(event, OrchestrationEvent::InputRequested { .. })));
    assert!(kinds.iter().any(|event| matches!(
        event,
        OrchestrationEvent::InputResolved { response, .. } if response.decision == "approve"
    )));
}

#[tokio::test]
async fn requested_changes_rerun_the_producer_with_the_users_words() {
    let agent = ScriptedAgent::new(vec![
        ok(json!("plan v1")),
        ok(json!("plan v2")),
        ok(json!("built")),
    ]);
    let handle = approval_runner(agent.clone(), json!({}))
        .start(run_id("approve-revise"), input())
        .unwrap();
    let first = waiting_question(&handle).await;
    handle
        .resolve_input(&first.id, answer("request_changes", Some("split step 2")))
        .await
        .unwrap();
    let mut watch = handle.watch();
    wait_until(&mut watch, |state| {
        state.steps[&node("approve")].attempts.len() == 2
            && state.status == OrchestrationStatus::WaitingForInput
    })
    .await;
    let second = handle.snapshot().steps[&node("approve")]
        .pending_input
        .clone()
        .unwrap();
    assert_ne!(second.id, first.id);
    assert_eq!(second.subject, json!("plan v2"));
    handle
        .resolve_input(&second.id, answer("approve", None))
        .await
        .unwrap();
    let output = handle.wait().await.unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);

    let requests = agent.requests();
    assert_eq!(requests.len(), 3);
    let revised = &requests[1];
    assert_eq!(revised.node_id, node("plan"));
    assert_eq!(revised.input["previous_result"], "plan v1");
    let change = revised.feedback.last().unwrap();
    assert_eq!(change.code, CHANGES_REQUESTED);
    assert_eq!(change.message, "split step 2");
    assert!(event_kinds(&output).iter().any(|event| matches!(
        event,
        OrchestrationEvent::StepRetryScheduled { node_id, triggered_by, .. }
            if node_id == &node("plan") && triggered_by == &node("approve")
    )));
}

#[tokio::test]
async fn approving_with_notes_revises_the_result_and_does_not_ask_again() {
    let agent = ScriptedAgent::new(vec![
        ok(json!("plan v1")),
        ok(json!("plan v2")),
        ok(json!("built")),
    ]);
    let handle = approval_runner(agent.clone(), json!({"revise_on_notes": true}))
        .start(run_id("approve-notes"), input())
        .unwrap();
    let question = waiting_question(&handle).await;
    handle
        .resolve_input(&question.id, answer("approve", Some("drop step 3")))
        .await
        .unwrap();
    let output = handle.wait().await.unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    let requests = agent.requests();
    assert_eq!(requests.len(), 3, "plan, revised plan, build");
    let revised = &requests[1];
    assert_eq!(revised.node_id, node("plan"));
    assert_eq!(revised.input["previous_result"], "plan v1");
    let change = revised.feedback.last().unwrap();
    assert_eq!(change.code, CHANGES_APPROVED);
    assert_eq!(change.message, "drop step 3");
    // Build works from the revised plan, with the notes still passed on.
    assert_eq!(requests[2].input["plan"], "plan v2");
    assert_eq!(requests[2].input["notes"], "drop step 3");
    let approval = output.state.steps[&node("approve")]
        .output
        .as_ref()
        .unwrap();
    assert_eq!(approval["decision"], "approved");
    assert_eq!(approval["subject"], "plan v2");
    let asked = event_kinds(&output)
        .iter()
        .filter(|event| matches!(event, OrchestrationEvent::InputRequested { .. }))
        .count();
    assert_eq!(asked, 1, "the revised plan is not put to the user again");
}

#[tokio::test]
async fn approving_without_notes_never_revises() {
    let agent = ScriptedAgent::new(vec![ok(json!("plan v1")), ok(json!("built"))]);
    let handle = approval_runner(agent.clone(), json!({"revise_on_notes": true}))
        .start(run_id("approve-plain"), input())
        .unwrap();
    let question = waiting_question(&handle).await;
    handle
        .resolve_input(&question.id, answer("approve", Some("  ")))
        .await
        .unwrap();
    let output = handle.wait().await.unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    assert_eq!(agent.requests().len(), 2);
}

#[tokio::test]
async fn revisions_do_not_use_up_the_producers_own_retries() {
    let rate_limited = || {
        Behavior::Return(Err(AgentExecutionError::retryable(
            "BACKEND_ERROR",
            "RateLimited",
            RetryReason::BackendRateLimited,
        )))
    };
    // plan allows 2 attempts; after a revision it still gets its retry.
    let agent = ScriptedAgent::new(vec![
        ok(json!("plan v1")),
        rate_limited(),
        ok(json!("plan v2")),
        ok(json!("built")),
    ]);
    let handle = approval_runner(agent.clone(), json!({}))
        .start(run_id("approve-budget"), input())
        .unwrap();
    let first = waiting_question(&handle).await;
    handle
        .resolve_input(&first.id, answer("request_changes", Some("more detail")))
        .await
        .unwrap();
    let mut watch = handle.watch();
    wait_until(&mut watch, |state| {
        state.steps[&node("approve")].attempts.len() == 2
            && state.status == OrchestrationStatus::WaitingForInput
    })
    .await;
    let second = handle.snapshot().steps[&node("approve")]
        .pending_input
        .clone()
        .unwrap();
    handle
        .resolve_input(&second.id, answer("approve", None))
        .await
        .unwrap();
    let output = handle.wait().await.unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    assert_eq!(output.state.steps[&node("plan")].attempts.len(), 3);
}

#[tokio::test]
async fn answers_that_were_not_offered_are_refused_and_the_step_keeps_waiting() {
    let agent = ScriptedAgent::new(vec![ok(json!("plan")), ok(json!("built"))]);
    let handle = approval_runner(agent, json!({"max_revisions": 0}))
        .start(run_id("approve-invalid"), input())
        .unwrap();
    let question = waiting_question(&handle).await;
    let offered: Vec<_> = question.decisions.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(offered, ["approve", "reject"], "no revisions left to offer");
    for (bad, text) in [("request_changes", Some("x")), ("maybe", None)] {
        let error = handle
            .resolve_input(&question.id, answer(bad, text))
            .await
            .expect_err("not offered");
        assert!(matches!(error, ControlError::Rejected(_)), "{error:?}");
    }
    assert!(handle
        .resolve_input("other-question", answer("approve", None))
        .await
        .is_err());
    assert_eq!(
        handle.snapshot().status,
        OrchestrationStatus::WaitingForInput
    );
    handle
        .resolve_input(&question.id, answer("approve", None))
        .await
        .unwrap();
    assert_eq!(
        handle.wait().await.unwrap().state.status,
        OrchestrationStatus::Completed
    );
}

#[tokio::test]
async fn changes_need_text() {
    let agent = ScriptedAgent::new(vec![ok(json!("plan")), ok(json!("built"))]);
    let handle = approval_runner(agent, json!({}))
        .start(run_id("approve-text"), input())
        .unwrap();
    let question = waiting_question(&handle).await;
    assert!(handle
        .resolve_input(&question.id, answer("request_changes", Some("  ")))
        .await
        .is_err());
    handle
        .resolve_input(&question.id, answer("approve", None))
        .await
        .unwrap();
    assert_eq!(
        handle.wait().await.unwrap().state.status,
        OrchestrationStatus::Completed
    );
}

#[tokio::test]
async fn rejecting_stops_the_run() {
    let agent = ScriptedAgent::new(vec![ok(json!("plan"))]);
    let handle = approval_runner(agent.clone(), json!({}))
        .start(run_id("approve-reject"), input())
        .unwrap();
    let question = waiting_question(&handle).await;
    handle
        .resolve_input(&question.id, answer("reject", Some("wrong approach")))
        .await
        .unwrap();
    let output = handle.wait().await.unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Failed);
    let error = output.result.error.unwrap();
    assert_eq!(error.code, "approval_rejected");
    assert!(error.message.contains("wrong approach"));
    assert_eq!(agent.requests().len(), 1, "build never ran");
}

#[tokio::test]
async fn auto_approve_passes_unless_the_step_requires_a_person() {
    let agent = ScriptedAgent::new(vec![ok(json!("plan")), ok(json!("built"))]);
    let output = approval_runner(agent, json!({}))
        .with_options(RunOptions { auto_approve: true })
        .run(run_id("approve-auto"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    let approval = output.state.steps[&node("approve")]
        .output
        .as_ref()
        .unwrap();
    assert_eq!(approval["decision"], "approved");
    assert_eq!(approval["by"], "auto");
    assert!(output.state.options.auto_approve, "kept with the run");

    let agent = ScriptedAgent::new(vec![ok(json!("plan")), ok(json!("built"))]);
    let handle = approval_runner(agent, json!({"allow_auto_approve": false}))
        .with_options(RunOptions { auto_approve: true })
        .start(run_id("approve-person"), input())
        .unwrap();
    let question = waiting_question(&handle).await;
    handle
        .resolve_input(&question.id, answer("approve", None))
        .await
        .unwrap();
    assert_eq!(
        handle.wait().await.unwrap().state.status,
        OrchestrationStatus::Completed
    );
}

#[tokio::test]
async fn nothing_to_review_skips_the_question() {
    let agent = ScriptedAgent::new(vec![ok(json!("")), ok(json!("built"))]);
    let output = approval_runner(agent, json!({"skip_if_empty": ""}))
        .run(run_id("approve-skip"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    assert_eq!(
        output.state.steps[&node("approve")]
            .output
            .as_ref()
            .unwrap()["decision"],
        "skipped"
    );
}

#[tokio::test]
async fn a_subject_that_is_not_there_is_nothing_to_review() {
    let agent = ScriptedAgent::new(vec![ok(json!("plan")), ok(json!("built"))]);
    let subject = json!({"type": "node_output", "node_id": "plan", "pointer": "/manual_checks"});
    let output = approval_runner(agent, json!({"subject": subject, "skip_if_empty": ""}))
        .run(run_id("approve-absent"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Completed);
    assert_eq!(
        output.state.steps[&node("approve")]
            .output
            .as_ref()
            .unwrap()["decision"],
        "skipped"
    );
}

#[tokio::test]
async fn waiting_for_an_answer_is_not_a_stall_and_does_not_use_the_time_budget() {
    let agent = ScriptedAgent::new(vec![ok(json!("plan")), ok(json!("built"))]);
    let mut definition = approval_definition(json!({}));
    definition.policies.stall_timeout_ms = Some(30);
    definition.policies.max_elapsed_ms = Some(2_000);
    let handle = OrchestrationRunner::new(compiled(definition), agent)
        .with_available_tools(Vec::<String>::new())
        .start(run_id("approve-wait"), input())
        .unwrap();
    let question = waiting_question(&handle).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        handle.snapshot().status,
        OrchestrationStatus::WaitingForInput
    );
    handle
        .resolve_input(&question.id, answer("approve", None))
        .await
        .unwrap();
    assert_eq!(
        handle.wait().await.unwrap().state.status,
        OrchestrationStatus::Completed
    );
}

#[tokio::test]
async fn cancelling_while_waiting_ends_the_run() {
    let agent = ScriptedAgent::new(vec![ok(json!("plan"))]);
    let handle = approval_runner(agent, json!({}))
        .start(run_id("approve-cancel"), input())
        .unwrap();
    waiting_question(&handle).await;
    handle.cancel();
    let output = handle.wait().await.unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Cancelled);
    assert!(output.state.steps[&node("approve")].pending_input.is_none());
}

// ---------------------------------------------------------------------------
// Subflows

/// Runs every subflow as `child`, with scripted agents, the way the engine
/// runs a real one.
struct TestSubflows {
    child: Arc<CompiledOrchestration>,
    agent: Arc<ScriptedAgent>,
    requests: Mutex<Vec<SubflowRequest>>,
}

#[async_trait]
impl SubflowExecutor for TestSubflows {
    async fn execute(
        &self,
        request: SubflowRequest,
        context: &mut StepContext,
    ) -> Result<Value, AgentExecutionError> {
        self.requests.lock().unwrap().push(request.clone());
        let handle = OrchestrationRunner::new(self.child.clone(), self.agent.clone())
            .with_available_tools(Vec::<String>::new())
            .with_options(request.options)
            .with_depth(request.depth)
            .start(
                OrchestrationRunId::new(format!("{}-child", request.run_id)),
                request.input,
            )
            .map_err(|error| AgentExecutionError::new("subflow_failed", error.to_string()))?;
        drive_child(handle, context, request.node_id.as_str()).await
    }
}

/// input → sub (runs the `child` flow on the request) → output.
fn subflow_runner(
    child: OrchestrationDefinition,
    agent: Arc<ScriptedAgent>,
) -> (OrchestrationRunner, Arc<TestSubflows>) {
    let parent: OrchestrationDefinition = serde_json::from_value(json!({
        "schema_version": 1, "id": "parent.flow", "revision": 1, "name": "Parent",
        "nodes": [
            {"id": "input", "name": "Input", "type": "input", "config": {}},
            {"id": "sub", "name": "Gather", "type": "subflow",
             "config": {"target": {"type": "flow", "id": child.id.as_str()}},
             "input_bindings": [{"target": "request", "source": {"type": "run_input", "pointer": "/request"}}]},
            {"id": "output", "name": "Output", "type": "output",
             "config": {"source": {"type": "node_output", "node_id": "sub", "pointer": ""}, "strict": false}}
        ],
        "edges": [
            {"id": "e1", "source": "input", "target": "sub", "condition": "on_success"},
            {"id": "e2", "source": "sub", "target": "output", "condition": "on_success"}
        ]
    }))
    .unwrap();
    let executor = Arc::new(TestSubflows {
        child: compiled(child),
        agent: agent.clone(),
        requests: Mutex::default(),
    });
    let runner = OrchestrationRunner::new(compiled(parent), agent)
        .with_available_tools(Vec::<String>::new())
        .with_subflows(executor.clone());
    (runner, executor)
}

#[tokio::test]
async fn a_subflow_runs_another_flow_and_its_output_is_the_nodes() {
    let agent = ScriptedAgent::new(vec![ok(json!("researched")), ok(json!("built"))]);
    let (runner, executor) = subflow_runner(approval_definition(json!({})), agent.clone());
    let output = runner
        .with_options(RunOptions { auto_approve: true })
        .run(run_id("sub-ok"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        output.state.status,
        OrchestrationStatus::Completed,
        "{:?}",
        output.result
    );
    assert_eq!(output.result.output, Some(json!("built")));
    let requests = executor.requests.lock().unwrap();
    assert_eq!(requests[0].input, json!({"request": "do the work"}));
    assert_eq!(requests[0].depth, 1);
    assert!(
        requests[0].options.auto_approve,
        "the child follows the run's options"
    );
}

#[tokio::test]
async fn a_childs_question_is_asked_through_the_parent() {
    let agent = ScriptedAgent::new(vec![ok(json!("plan")), ok(json!("built"))]);
    let (runner, _) = subflow_runner(approval_definition(json!({})), agent);
    let handle = runner.start(run_id("sub-ask"), input()).unwrap();
    let mut watch = handle.watch();
    wait_until(&mut watch, |state| {
        state.status == OrchestrationStatus::WaitingForInput
    })
    .await;
    let question = handle.snapshot().steps[&node("sub")]
        .pending_input
        .clone()
        .expect("the parent step asks for the child");
    assert_eq!(question.kind, "approval");
    assert_eq!(question.id, "sub/approve:1");
    assert_eq!(question.subject, json!("plan"));
    handle
        .resolve_input(&question.id, answer("approve", None))
        .await
        .unwrap();
    let output = handle.wait().await.unwrap();
    assert_eq!(
        output.state.status,
        OrchestrationStatus::Completed,
        "{:?}",
        output.result
    );
    assert_eq!(output.result.output, Some(json!("built")));
}

#[tokio::test]
async fn cancelling_the_parent_cancels_the_child() {
    let agent = ScriptedAgent::new(vec![ok(json!("plan"))]);
    let (runner, _) = subflow_runner(approval_definition(json!({})), agent);
    let handle = runner.start(run_id("sub-cancel"), input()).unwrap();
    let mut watch = handle.watch();
    wait_until(&mut watch, |state| {
        state.status == OrchestrationStatus::WaitingForInput
    })
    .await;
    handle.cancel();
    let output = handle.wait().await.unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Cancelled);
}

#[tokio::test]
async fn a_failing_child_fails_the_node_with_its_reason() {
    let agent = ScriptedAgent::new(vec![ok(json!("plan"))]);
    let (runner, _) = subflow_runner(approval_definition(json!({})), agent);
    let handle = runner.start(run_id("sub-fail"), input()).unwrap();
    let mut watch = handle.watch();
    wait_until(&mut watch, |state| {
        state.status == OrchestrationStatus::WaitingForInput
    })
    .await;
    let question = handle.snapshot().steps[&node("sub")]
        .pending_input
        .clone()
        .unwrap();
    handle
        .resolve_input(&question.id, answer("reject", Some("wrong approach")))
        .await
        .unwrap();
    let output = handle.wait().await.unwrap();
    assert_eq!(output.state.status, OrchestrationStatus::Failed);
    let error = output.result.error.unwrap();
    assert_eq!(error.code, "subflow_failed");
    assert!(
        error.message.contains("wrong approach"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn without_a_host_for_subflows_the_node_fails_clearly() {
    let agent = ScriptedAgent::new(Vec::new());
    let (runner, _) = subflow_runner(approval_definition(json!({})), agent.clone());
    let bare = OrchestrationRunner::new(runner.compiled().clone(), agent)
        .with_available_tools(Vec::<String>::new());
    let output = bare
        .run(run_id("sub-bare"), input(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(output.result.error.unwrap().code, "subflows_unavailable");
}

mod approaches;
