//! Steering: a message sent while a run works joins the conversation at the run's next step.

use std::collections::HashMap;

use rusty_agent_core::agent::Agent;
use rusty_agent_core::capabilities::{AgentCapabilities, WorkspaceCapabilities};
use rusty_protocol::backend::{
    BackendBinding, BackendCapabilities, BackendDescriptor, BackendReference, ExecutionEvent,
    ExecutionRequest, ExecutionResult,
};
use rusty_protocol::commands::{AgentCommand, AgentStatus, UserInput};
use rusty_protocol::effects::AgentEffect;
use rusty_protocol::events::AgentEvent;
use rusty_protocol::ids::{
    AgentId, BackendId, ConfigurationId, IntegrationId, RequestId, RunId, SessionId, ToolCallId,
};
use rusty_protocol::messages::{ContentBlock, MessageRole};
use rusty_protocol::tools::{
    AgentToolset, PermissionMode, ToolCall, ToolCapability, ToolDescriptor, ToolPolicy, ToolResult,
};
use rusty_protocol::usage::{AgentBudget, Cost, ModelUsage};

fn agent(permission: PermissionMode) -> Agent {
    let descriptor_id = rusty_protocol::ids::ToolId::new();
    Agent::new(
        AgentId::new(),
        SessionId::new(),
        None,
        0,
        "system".into(),
        BackendBinding {
            reference: BackendReference {
                integration: IntegrationId::new(),
                configuration: ConfigurationId::new(),
                model: None,
            },
            descriptor: BackendDescriptor {
                id: BackendId::new(),
                name: "tool-race-backend".into(),
                description: "deterministic test backend".into(),
                capabilities: BackendCapabilities {
                    tool_calls: true,
                    ..Default::default()
                },
            },
        },
        AgentCapabilities {
            tools: AgentToolset {
                tools: HashMap::from([(
                    descriptor_id,
                    ToolCapability {
                        descriptor: ToolDescriptor {
                            id: descriptor_id,
                            name: "test-tool".into(),
                            description: "test tool".into(),
                            input_schema: serde_json::json!({"type": "object"}),
                        },
                        policy: ToolPolicy {
                            permission,
                            enabled: true,
                        },
                        delegatable: false,
                    },
                )]),
            },
            can_spawn_agents: false,
            max_child_depth: None,
            workspace: WorkspaceCapabilities {
                can_read: true,
                can_write: false,
                can_search: true,
            },
            backend: BackendCapabilities {
                tool_calls: true,
                ..Default::default()
            },
        },
        AgentBudget::default(),
    )
}

fn start(agent: &mut Agent) -> rusty_protocol::ids::RunId {
    agent
        .apply(AgentCommand::StartRun {
            input: UserInput {
                text: "tool race".into(),
                attachments: vec![],
            },
        })
        .iter()
        .find_map(|effect| match effect {
            AgentEffect::ExecuteBackend { request } => Some(request.run_id),
            _ => None,
        })
        .expect("backend request")
}

fn request_tool(agent: &mut Agent, run_id: rusty_protocol::ids::RunId) -> ToolCallId {
    let call_id = ToolCallId::new();
    let effects = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: rusty_protocol::ids::RequestId::new(),
            call: ToolCall {
                id: call_id,
                name: "test-tool".into(),
                arguments: serde_json::json!({}),
            },
        },
    });
    assert!(effects.iter().any(|effect| matches!(
        effect,
        AgentEffect::ExecuteTool { .. } | AgentEffect::RequestPermission { .. }
    )));
    call_id
}

fn steer(agent: &mut Agent, text: &str) -> Vec<AgentEffect> {
    agent.apply(AgentCommand::Steer {
        input: UserInput {
            text: text.into(),
            attachments: vec![],
        },
    })
}

fn backend_done(agent: &mut Agent, run_id: RunId, finish_reason: &str) -> Vec<AgentEffect> {
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result: ExecutionResult {
                request_id: RequestId::new(),
                usage: ModelUsage::default(),
                cost: Cost::default(),
                finish_reason: finish_reason.into(),
            },
        },
    })
}

fn tool_done(agent: &mut Agent, call_id: ToolCallId) -> Vec<AgentEffect> {
    agent.apply(AgentCommand::ToolCompleted {
        call_id,
        result: ToolResult {
            call_id,
            output: serde_json::json!({"ok": true}),
            is_error: false,
            hints: Vec::new(),
        },
    })
}

fn request(effects: &[AgentEffect]) -> Option<&ExecutionRequest> {
    effects.iter().find_map(|effect| match effect {
        AgentEffect::ExecuteBackend { request } => Some(request),
        _ => None,
    })
}

fn last_text(request: &ExecutionRequest) -> (MessageRole, String) {
    let last = request.messages.last().expect("a message");
    let text = last
        .content
        .iter()
        .find_map(|block| match block {
            ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_default();
    (last.role, text)
}

fn delivered(effects: &[AgentEffect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            AgentEffect::Emit {
                event: AgentEvent::UserInputDelivered { text, .. },
            } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn steer_waits_for_the_tool_then_joins_the_next_request() {
    let mut agent = agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    let call_id = request_tool(&mut agent, run_id);

    assert!(steer(&mut agent, "use the other file").is_empty());
    // The model's tool turn ends while the tool still runs: nothing is sent yet.
    assert!(request(&backend_done(&mut agent, run_id, "tool_use")).is_none());
    assert_eq!(agent.state.pending_steers.len(), 1);

    let effects = tool_done(&mut agent, call_id);
    let next = request(&effects).expect("the run carries on");
    assert_eq!(next.run_id, run_id);
    assert_eq!(
        last_text(next),
        (MessageRole::User, "use the other file".to_string())
    );
    assert_eq!(delivered(&effects), ["use the other file"]);
    assert!(agent.state.pending_steers.is_empty());
    assert_eq!(agent.state.active_run, Some(run_id));
}

#[test]
fn steer_at_the_final_answer_keeps_the_run_going() {
    let mut agent = agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    steer(&mut agent, "one more thing");
    steer(&mut agent, "and another");

    let effects = backend_done(&mut agent, run_id, "end_turn");
    assert!(!effects
        .iter()
        .any(|effect| matches!(effect, AgentEffect::FinishRun { .. })));
    let next = request(&effects).expect("another turn");
    assert_eq!(next.run_id, run_id);
    assert_eq!(delivered(&effects), ["one more thing", "and another"]);
    assert_eq!(
        last_text(next),
        (MessageRole::User, "and another".to_string())
    );
    assert_eq!(agent.state.status, AgentStatus::WaitingForBackend);

    // With nothing more sent, the next final answer ends the run.
    let done = backend_done(&mut agent, run_id, "end_turn");
    assert!(done
        .iter()
        .any(|effect| matches!(effect, AgentEffect::FinishRun { .. })));
}

#[test]
fn steer_waits_while_paused_and_joins_on_resume() {
    let mut agent = agent(PermissionMode::Allow);
    start(&mut agent);
    agent.apply(AgentCommand::Pause);
    steer(&mut agent, "while paused");

    let effects = agent.apply(AgentCommand::Resume);
    let next = request(&effects).expect("resumed request");
    assert_eq!(
        last_text(next),
        (MessageRole::User, "while paused".to_string())
    );
    let users = agent
        .state
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
        .count();
    assert_eq!(users, 2, "the steer is added once");
}

#[test]
fn cancelling_drops_undelivered_steers() {
    let mut agent = agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    request_tool(&mut agent, run_id);
    steer(&mut agent, "too late");

    agent.apply(AgentCommand::Cancel);
    assert_eq!(agent.state.status, AgentStatus::Cancelled);
    assert!(agent.state.pending_steers.is_empty());
    assert!(agent.state.queued_inputs.is_empty());
    assert!(agent.apply(AgentCommand::StartNextQueuedRun).is_empty());
}

#[test]
fn steer_after_the_run_ended_starts_nothing() {
    let mut agent = agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    backend_done(&mut agent, run_id, "end_turn");
    assert!(steer(&mut agent, "too late").is_empty());
    assert!(agent.state.active_run.is_none());
    assert!(agent.state.pending_steers.is_empty());
}
