//! Helpers shared by the run monitor and supervisor tests: an agent whose
//! profile sets `supervision`, and ways to drive its run.
#![allow(dead_code)]

pub use std::collections::HashMap;

pub use rusty_agent_core::agent::Agent;
pub use rusty_agent_core::capabilities::{AgentCapabilities, WorkspaceCapabilities};
pub use rusty_protocol::backend::{
    BackendBinding, BackendCapabilities, BackendDescriptor, BackendReference, ExecutionEvent,
    ExecutionRequest, ExecutionResult,
};
#[allow(unused_imports)]
pub use rusty_protocol::commands::{Advice, AdviceVerdict, AgentCommand, UserInput};
pub use rusty_protocol::effects::AgentEffect;
pub use rusty_protocol::events::AgentEvent;
pub use rusty_protocol::ids::{
    AgentId, BackendId, ConfigurationId, IntegrationId, RequestId, RunId, SessionId, ToolCallId,
    ToolId,
};
pub use rusty_protocol::messages::{AgentMessage, ContentBlock};
pub use rusty_protocol::tools::{
    AgentToolset, PermissionMode, ToolCall, ToolCapability, ToolDescriptor, ToolPolicy, ToolResult,
};
pub use rusty_protocol::usage::{AgentBudget, Cost, ModelUsage, UsageValue};
pub use serde_json::{json, Value};

pub fn agent(supervision: Value) -> Agent {
    let tools = [
        ("read_file", PermissionMode::Allow),
        ("edit_file", PermissionMode::Allow),
        ("update_todos", PermissionMode::Allow),
    ]
    .into_iter()
    .map(|(name, permission)| {
        let id = ToolId::new();
        (
            id,
            ToolCapability {
                descriptor: ToolDescriptor {
                    id,
                    name: name.into(),
                    description: name.into(),
                    input_schema: json!({"type": "object"}),
                },
                policy: ToolPolicy {
                    permission,
                    enabled: true,
                },
                delegatable: true,
            },
        )
    })
    .collect::<HashMap<_, _>>();
    let mut agent = Agent::new(
        AgentId::new(),
        SessionId::new(),
        None,
        0,
        String::new(),
        BackendBinding {
            reference: BackendReference {
                integration: IntegrationId::new(),
                configuration: ConfigurationId::new(),
                model: None,
            },
            descriptor: BackendDescriptor {
                id: BackendId::new(),
                name: "fake".into(),
                description: "fake".into(),
                capabilities: BackendCapabilities::default(),
            },
        },
        AgentCapabilities {
            tools: AgentToolset { tools },
            can_spawn_agents: false,
            max_child_depth: None,
            workspace: WorkspaceCapabilities {
                can_read: true,
                can_write: true,
                can_search: false,
            },
            backend: BackendCapabilities::default(),
        },
        AgentBudget::default(),
    );
    agent.apply(AgentCommand::SetBehaviorProfile {
        library: Vec::new(),
        allow_commands: false,
        profile: json!({
            "schema_version": 1, "id": "watched", "revision": 1, "name": "Watched",
            "supervision": supervision
        }),
    });
    agent
}

pub fn start(agent: &mut Agent) -> (RunId, Vec<AgentEffect>) {
    let effects = agent.apply(AgentCommand::StartRun {
        input: UserInput {
            text: "go".into(),
            attachments: vec![],
        },
    });
    let run_id = request(&effects).expect("first request").run_id;
    (run_id, effects)
}

pub fn request(effects: &[AgentEffect]) -> Option<&ExecutionRequest> {
    effects.iter().find_map(|effect| match effect {
        AgentEffect::ExecuteBackend { request } => Some(request),
        _ => None,
    })
}

pub fn tool(
    agent: &mut Agent,
    run_id: RunId,
    name: &str,
    arguments: Value,
) -> (ToolCallId, Vec<AgentEffect>) {
    let call = ToolCall {
        id: ToolCallId::new(),
        name: name.into(),
        arguments,
    };
    let id = call.id;
    let effects = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: RequestId::new(),
            call,
        },
    });
    (id, effects)
}

pub fn complete(
    agent: &mut Agent,
    call_id: ToolCallId,
    output: Value,
    is_error: bool,
) -> Vec<AgentEffect> {
    agent.apply(AgentCommand::ToolCompleted {
        call_id,
        result: ToolResult {
            call_id,
            output,
            is_error,
            hints: Vec::new(),
        },
    })
}

pub fn events(effects: &[AgentEffect]) -> Vec<&AgentEvent> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            AgentEffect::Emit { event } => Some(event),
            _ => None,
        })
        .collect()
}

pub fn result_text(messages: &[AgentMessage], call_id: ToolCallId) -> String {
    messages
        .iter()
        .flat_map(|message| &message.content)
        .find_map(|block| match block {
            ContentBlock::ToolResult {
                call_id: id,
                result,
            } if *id == call_id => Some(result.output_preview.clone()),
            _ => None,
        })
        .expect("result recorded")
}

pub fn usage(input: u64) -> ModelUsage {
    ModelUsage {
        input_tokens: UsageValue::new(Some(input)),
        ..ModelUsage::default()
    }
}

pub fn end_turn_with(
    agent: &mut Agent,
    run_id: RunId,
    finish_reason: &str,
    input: u64,
) -> Vec<AgentEffect> {
    let request_id = RequestId::new();
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Completed {
            request_id,
            result: ExecutionResult {
                request_id,
                usage: usage(input),
                cost: Cost::default(),
                finish_reason: finish_reason.into(),
            },
        },
    })
}

/// One model turn with one tool call that finishes with `output`.
pub fn call(
    agent: &mut Agent,
    run_id: RunId,
    name: &str,
    arguments: Value,
    output: Value,
    is_error: bool,
) -> (ToolCallId, Vec<AgentEffect>) {
    let (id, mut effects) = tool(agent, run_id, name, arguments);
    effects.extend(end_turn_with(agent, run_id, "tool_use", 1_000));
    effects.extend(complete(agent, id, output, is_error));
    (id, effects)
}

pub fn signals(effects: &[AgentEffect]) -> Vec<(String, String, bool)> {
    events(effects)
        .into_iter()
        .filter_map(|event| match event {
            AgentEvent::SupervisionSignal {
                signal,
                level,
                decision_point,
                ..
            } => Some((signal.clone(), level.clone(), *decision_point)),
            _ => None,
        })
        .collect()
}

pub fn sig(signal: &str, level: &str, decision_point: bool) -> (String, String, bool) {
    (signal.into(), level.into(), decision_point)
}
