//! `agent_wait` through the real tool-call path: a scripted
//! `ToolCallRequested` reaches the runner, which runs the wait itself.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use rusty_agent_core::agent::Agent;
use rusty_agent_core::capabilities::{AgentCapabilities, WorkspaceCapabilities};
use rusty_protocol::backend::{
    BackendBinding, BackendCapabilities, BackendReference, ExecutionEvent, ExecutionResult,
};
use rusty_protocol::commands::{AgentCommand, AgentStatus, UserInput};
use rusty_protocol::events::{AgentEvent, AgentEventEnvelope};
use rusty_protocol::ids::{
    AgentId, ConfigurationId, IntegrationId, RequestId, RunId, SessionId, ToolCallId, ToolId,
};
use rusty_protocol::tools::{
    AgentToolset, PermissionMode, ToolCall, ToolCapability, ToolDescriptor, ToolPolicy,
};
use rusty_protocol::usage::AgentBudget;
use rusty_runtime::agent_runner::{AgentRunner, AgentTask, RunnerServices};
use rusty_runtime::scheduler::{Scheduler, SchedulerConfig};
use rusty_runtime::session_runtime::LiveStateTable;
use rusty_runtime::testing::{FakeBackend, FakeToolRegistry};
use rusty_runtime::traits::{EventSink, ExecutionBackend, ToolRegistry, Workspace};
use rusty_runtime::wait_tool::{self, WakeReason, AGENT_WAIT_TOOL_NAME};
use rusty_runtime::workspace::FakeWorkspace;
use rusty_tool_api::{CancellationToken, ToolError, ToolExecutor, ToolInput, ToolResult};

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<AgentEventEnvelope>>,
}

impl EventSink for RecordingSink {
    fn send(&self, event: AgentEventEnvelope) {
        self.events.lock().unwrap().push(event);
    }
}

impl RecordingSink {
    /// The finished call's result preview and whether it was an error.
    fn finished(&self, call_id: ToolCallId) -> Option<String> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .find_map(|envelope| match &envelope.event {
                AgentEvent::ToolCallCompleted {
                    call_id: id,
                    result,
                } if *id == call_id => Some(result.output_preview.clone()),
                _ => None,
            })
    }
}

/// `run_command` as an IDE registers it: records each call's arguments and
/// answers with the next scripted output.
struct ScriptedCommand {
    calls: Arc<Mutex<Vec<serde_json::Value>>>,
    outputs: Mutex<Vec<&'static str>>,
}

#[async_trait]
impl ToolExecutor for ScriptedCommand {
    fn descriptor(&self) -> rusty_tool_api::ToolDescriptor {
        rusty_tool_api::ToolDescriptor {
            id: rusty_tool_api::ToolId::new("run_command"),
            name: "run_command".into(),
            description: "runs a program".into(),
            input_schema: serde_json::json!({ "type": "object" }),
        }
    }

    async fn execute(
        &self,
        input: ToolInput,
        _cancel: CancellationToken,
    ) -> Result<ToolResult, ToolError> {
        self.calls.lock().unwrap().push(input.arguments);
        let mut outputs = self.outputs.lock().unwrap();
        let output = if outputs.len() > 1 {
            outputs.remove(0)
        } else {
            outputs[0]
        };
        Ok(ToolResult {
            call_id: "run_command".into(),
            output: serde_json::Value::String(format!("{output}\n(command exited with code 0)")),
            is_error: false,
            hints: Vec::new(),
        })
    }
}

fn capability(name: &str) -> (ToolId, ToolCapability) {
    let id = ToolId::new();
    (
        id,
        ToolCapability {
            descriptor: ToolDescriptor {
                id,
                name: name.into(),
                description: String::new(),
                input_schema: serde_json::json!({ "type": "object" }),
            },
            policy: ToolPolicy {
                permission: PermissionMode::Allow,
                enabled: true,
            },
            delegatable: false,
        },
    )
}

struct Harness {
    commands: tokio::sync::mpsc::Sender<AgentCommand>,
    sink: Arc<RecordingSink>,
    run_id: RunId,
    cancel: CancellationToken,
    runner: tokio::task::JoinHandle<()>,
}

/// A root agent in the middle of a run, offered `tools` (by name), with
/// `registry` behind them and one tool-execution permit in all.
fn start(tools: &[&str], registry: FakeToolRegistry) -> Harness {
    let request_id = RequestId::new();
    let backend: Arc<dyn ExecutionBackend> =
        Arc::new(FakeBackend::new().with_result(ExecutionResult {
            request_id,
            usage: Default::default(),
            cost: Default::default(),
            finish_reason: "end_turn".into(),
        }));
    let mut agent = Agent::new(
        AgentId::new(),
        SessionId::new(),
        None,
        0,
        "root".into(),
        BackendBinding {
            reference: BackendReference {
                integration: IntegrationId::new(),
                configuration: ConfigurationId::new(),
                model: None,
            },
            descriptor: backend.descriptor(),
        },
        AgentCapabilities {
            tools: AgentToolset {
                tools: tools
                    .iter()
                    .map(|name| capability(name))
                    .collect::<HashMap<_, _>>(),
            },
            can_spawn_agents: false,
            max_child_depth: Some(0),
            workspace: WorkspaceCapabilities {
                can_read: true,
                can_write: true,
                can_search: true,
            },
            backend: BackendCapabilities::default(),
        },
        AgentBudget::default(),
    );
    let run_id = RunId::new();
    agent.state.active_run = Some(run_id);
    agent.state.status = AgentStatus::Executing;
    let agent_id = agent.id;

    let sink = Arc::new(RecordingSink::default());
    let scheduler = Arc::new(Scheduler::new(SchedulerConfig {
        max_concurrent_tool_executions: 1,
        ..SchedulerConfig::default()
    }));
    let cancel = CancellationToken::new();
    let (task, commands) = AgentTask::new(agent_id);
    let registry: Arc<dyn ToolRegistry> = Arc::new(registry);
    let workspace: Arc<dyn Workspace> = Arc::new(FakeWorkspace::new());
    let mut runner = AgentRunner::new(
        agent,
        task,
        RunnerServices {
            backend,
            tool_registry: registry,
            workspace,
            event_sink: sink.clone(),
            scheduler,
        },
        cancel.clone(),
        LiveStateTable::default(),
    );
    let runner = tokio::spawn(async move { runner.run().await });
    Harness {
        commands,
        sink,
        run_id,
        cancel,
        runner,
    }
}

impl Harness {
    async fn call(&self, name: &str, arguments: serde_json::Value) -> ToolCallId {
        let call_id = ToolCallId::new();
        self.commands
            .send(AgentCommand::BackendEvent {
                run_id: self.run_id,
                event: ExecutionEvent::ToolCallRequested {
                    request_id: RequestId::new(),
                    call: ToolCall {
                        id: call_id,
                        name: name.into(),
                        arguments,
                    },
                },
            })
            .await
            .unwrap();
        call_id
    }

    async fn result(&self, call_id: ToolCallId) -> String {
        until(|| self.sink.finished(call_id).is_some(), "the tool result").await;
        self.sink.finished(call_id).unwrap()
    }

    async fn stop(self) {
        self.cancel.cancel();
        tokio::time::timeout(Duration::from_secs(5), self.runner)
            .await
            .unwrap()
            .unwrap();
    }
}

async fn until(done: impl Fn() -> bool, what: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// A wait for a CI run, as a model calls it.
fn ci_wait() -> serde_json::Value {
    serde_json::json!({
        "waiting_for": "ci_run",
        "reason": "CI run",
        "check": { "program": "gh", "args": ["run", "list"], "until": { "output_matches": "completed" } }
    })
}

/// A session whose `run_command` always prints `output`.
fn start_with_command(output: &'static str) -> (Harness, Arc<Mutex<Vec<serde_json::Value>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut registry = FakeToolRegistry::new();
    registry.add_executor(Arc::new(ScriptedCommand {
        calls: calls.clone(),
        outputs: Mutex::new(vec![output]),
    }));
    let harness = start(&[AGENT_WAIT_TOOL_NAME, "run_command"], registry);
    (harness, calls)
}

/// Wakes call `call_id` once its wait is running.
async fn wake_when_waiting(call_id: ToolCallId, reason: WakeReason) {
    until(
        || wait_tool::wake(&call_id.to_string(), reason.clone()),
        "the wait to start",
    )
    .await;
}

#[tokio::test]
async fn a_host_wakes_a_wait_by_its_call_id() {
    let (harness, _) = start_with_command("in_progress");
    let call = harness.call(AGENT_WAIT_TOOL_NAME, ci_wait()).await;
    wake_when_waiting(call, WakeReason::Event("background job-1 finished".into())).await;
    let result = harness.result(call).await;
    assert!(result.contains("background job-1 finished"), "{result}");
    harness.stop().await;
}

#[tokio::test]
async fn a_message_from_the_user_ends_the_wait() {
    let (harness, _) = start_with_command("in_progress");
    let call = harness.call(AGENT_WAIT_TOOL_NAME, ci_wait()).await;
    until(
        || wait_tool::is_waiting(&call.to_string()),
        "the wait to start",
    )
    .await;
    harness
        .commands
        .send(AgentCommand::Steer {
            input: UserInput {
                text: "the build is done".into(),
                attachments: Vec::new(),
            },
        })
        .await
        .unwrap();
    let result = harness.result(call).await;
    assert!(result.contains("the user sent you a message"), "{result}");
    harness.stop().await;
}

#[tokio::test]
async fn a_check_runs_through_run_command_marked_as_the_wait_s_own() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut registry = FakeToolRegistry::new();
    registry.add_executor(Arc::new(ScriptedCommand {
        calls: calls.clone(),
        outputs: Mutex::new(vec!["completed"]),
    }));
    let harness = start(&[AGENT_WAIT_TOOL_NAME, "run_command"], registry);
    let call = harness.call(AGENT_WAIT_TOOL_NAME, ci_wait()).await;
    let result = harness.result(call).await;
    assert!(result.contains("Done waiting"), "{result}");
    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["program"], "gh");
    assert_eq!(calls[0]["raw"], true);
    assert_eq!(calls[0]["approval_key"], format!("agent_wait:{call}"));
    harness.stop().await;
}

#[tokio::test]
async fn a_session_that_may_not_run_commands_cannot_run_a_check() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut registry = FakeToolRegistry::new();
    registry.add_executor(Arc::new(ScriptedCommand {
        calls: calls.clone(),
        outputs: Mutex::new(vec!["completed"]),
    }));
    // run_command is registered, but this agent is not offered it.
    let harness = start(&[AGENT_WAIT_TOOL_NAME], registry);
    let call = harness.call(AGENT_WAIT_TOOL_NAME, ci_wait()).await;
    let result = harness.result(call).await;
    assert!(result.contains("may not run commands"), "{result}");
    assert!(calls.lock().unwrap().is_empty());
    harness.stop().await;
}

#[tokio::test]
async fn a_wait_holds_no_tool_permit() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut registry = FakeToolRegistry::new();
    registry.add_executor(Arc::new(ScriptedCommand {
        calls: calls.clone(),
        outputs: Mutex::new(vec!["hello"]),
    }));
    let harness = start(&[AGENT_WAIT_TOOL_NAME, "run_command"], registry);
    let wait = harness.call(AGENT_WAIT_TOOL_NAME, ci_wait()).await;
    until(
        || wait_tool::is_waiting(&wait.to_string()),
        "the wait to start",
    )
    .await;
    // The scheduler has one permit; the command gets it while the wait runs.
    let command = harness
        .call("run_command", serde_json::json!({ "program": "echo" }))
        .await;
    let result = harness.result(command).await;
    assert!(result.contains("hello"), "{result}");
    assert!(
        harness.sink.finished(wait).is_none(),
        "the wait is still running"
    );
    harness.stop().await;
}

#[tokio::test]
async fn a_model_cannot_mark_its_own_command_as_a_wait_s_check() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let mut registry = FakeToolRegistry::new();
    registry.add_executor(Arc::new(ScriptedCommand {
        calls: calls.clone(),
        outputs: Mutex::new(vec!["hello"]),
    }));
    let harness = start(&["run_command"], registry);
    let command = harness
        .call(
            "run_command",
            serde_json::json!({ "program": "gh", "approval_key": "agent_wait:borrowed" }),
        )
        .await;
    harness.result(command).await;
    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls[0]["program"], "gh");
    assert!(calls[0].get("approval_key").is_none(), "{:?}", calls[0]);
    harness.stop().await;
}

#[tokio::test]
async fn a_pause_or_a_local_check_never_starts_a_wait() {
    let pause = serde_json::json!({ "waiting_for": "ci_run", "reason": "tests", "seconds": 600 });
    let mut local = ci_wait();
    local["check"]["program"] = "cargo".into();
    for (arguments, why) in [
        (pause, "does not pause for a fixed time"),
        (local, "only looks at this machine"),
    ] {
        let (harness, calls) = start_with_command("completed");
        let call = harness.call(AGENT_WAIT_TOOL_NAME, arguments).await;
        let result = harness.result(call).await;
        assert!(result.contains(why), "{result}");
        assert!(calls.lock().unwrap().is_empty());
        harness.stop().await;
    }
}
