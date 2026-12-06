//! Synchronous, I/O-free tests for the Phase 1 deterministic core transition surface.

use std::collections::HashMap;

use rusty_agent_core::agent::Agent;
use rusty_agent_core::capabilities::{AgentCapabilities, CapabilityError, WorkspaceCapabilities};
use rusty_agent_core::transitions::MAX_CONSECUTIVE_TOOL_TIMEOUTS;
use rusty_protocol::backend::{
    BackendBinding, BackendCapabilities, BackendDescriptor, BackendReference, ExecutionEvent,
    ExecutionResult,
};
use rusty_protocol::commands::{
    AgentCommand, AgentError, AgentResult, AgentStatus, PermissionDecision, UserInput,
};
use rusty_protocol::effects::{AgentEffect, ToolInheritance};
use rusty_protocol::events::{AgentEvent, AgentOutcome};
use rusty_protocol::ids::{
    AgentId, BackendId, ConfigurationId, IntegrationId, RequestId, RunId, SessionId, ToolCallId,
    ToolId,
};
use rusty_protocol::messages::{ContentBlock, MessageRole};
use rusty_protocol::tools::{
    AgentToolset, PermissionMode, ToolCall, ToolCapability, ToolDescriptor, ToolError, ToolPolicy,
    ToolResult,
};
use rusty_protocol::usage::{AgentBudget, AgentUsageSummary, Cost, ModelUsage, UsageValue};

fn create_agent(permission: PermissionMode) -> Agent {
    let tool_id = ToolId::new();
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
                name: "fake".into(),
                description: "fake backend".into(),
                capabilities: BackendCapabilities {
                    tool_calls: true,
                    ..Default::default()
                },
            },
        },
        AgentCapabilities {
            tools: AgentToolset {
                tools: HashMap::from([(
                    tool_id,
                    ToolCapability {
                        descriptor: ToolDescriptor {
                            id: tool_id,
                            name: "test-tool".into(),
                            description: "test".into(),
                            input_schema: serde_json::json!({"type": "object"}),
                        },
                        policy: ToolPolicy {
                            permission,
                            enabled: true,
                        },
                        delegatable: true,
                    },
                )]),
            },
            can_spawn_agents: true,
            max_child_depth: Some(3),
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
    let effects = agent.apply(AgentCommand::StartRun {
        input: UserInput {
            text: "hello".into(),
            attachments: vec![],
        },
    });
    assert!(matches!(
        effects[0],
        AgentEffect::Emit {
            event: AgentEvent::StateChanged { .. }
        }
    ));
    assert!(matches!(effects[1], AgentEffect::ExecuteBackend { .. }));
    assert!(matches!(
        effects[2],
        AgentEffect::Emit {
            event: AgentEvent::RunStarted { .. }
        }
    ));
    assert_eq!(agent.state.messages[0].role, MessageRole::User);
    agent.state.active_run.expect("active run")
}

#[test]
fn output_limited_response_is_incomplete_and_can_be_continued() {
    for reason in ["max_tokens", "length", "max_output_tokens"] {
        let mut agent = create_agent(PermissionMode::Allow);
        let run_id = start(&mut agent);
        let mut result = completed_result();
        result.finish_reason = reason.into();
        let effects = agent.apply(AgentCommand::BackendEvent {
            run_id,
            event: ExecutionEvent::Completed {
                request_id: result.request_id,
                result,
            },
        });
        assert!(effects.iter().any(|effect| matches!(effect,
            AgentEffect::Emit { event: AgentEvent::Failed { error } }
                if error.code == "OUTPUT_LIMIT_REACHED"
        )));
        assert!(!effects.iter().any(|effect| matches!(
            effect,
            AgentEffect::Emit {
                event: AgentEvent::Completed { .. }
            }
        )));
        assert!(agent.state.active_run.is_none());
        // Continuation is a new run in the same conversation, not a replay.
        start(&mut agent);
        assert_eq!(agent.state.messages.len(), 2);
    }
}

fn tool_call(call_id: ToolCallId) -> ToolCall {
    ToolCall {
        id: call_id,
        name: "test-tool".into(),
        arguments: serde_json::json!({"value": 1}),
    }
}

fn completed_result() -> ExecutionResult {
    ExecutionResult {
        request_id: RequestId::new(),
        usage: ModelUsage {
            input_tokens: UsageValue::new(Some(2)),
            output_tokens: UsageValue::new(Some(1)),
            total_tokens: UsageValue::new(Some(3)),
            ..Default::default()
        },
        cost: Cost::default(),
        finish_reason: "end_turn".into(),
    }
}

#[test]
fn tool_call_emits_execute_effect() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    let call_id = ToolCallId::new();
    let effects = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: RequestId::new(),
            call: tool_call(call_id),
        },
    });
    assert!(effects
        .iter()
        .any(|effect| matches!(effect, AgentEffect::ExecuteTool { .. })));
    assert!(agent.state.pending_tools.contains_key(&call_id));
}

#[test]
fn permission_ask_blocks_until_resolved() {
    let mut agent = create_agent(PermissionMode::Ask);
    let run_id = start(&mut agent);
    let call_id = ToolCallId::new();
    let effects = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: RequestId::new(),
            call: tool_call(call_id),
        },
    });
    let permission_id = effects
        .iter()
        .find_map(|effect| match effect {
            AgentEffect::RequestPermission { request } => Some(request.id),
            _ => None,
        })
        .expect("permission request");
    assert_eq!(agent.state.status, AgentStatus::WaitingForPermission);
    assert!(!effects
        .iter()
        .any(|effect| matches!(effect, AgentEffect::ExecuteTool { .. })));

    let approved = agent.apply(AgentCommand::PermissionResolved {
        id: permission_id,
        decision: PermissionDecision::Approved,
    });
    assert_eq!(agent.state.status, AgentStatus::Executing);
    assert!(approved
        .iter()
        .any(|effect| matches!(effect, AgentEffect::ExecuteTool { .. })));
}

#[test]
fn scripted_vertical_slice() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    let call_id = ToolCallId::new();

    let requested = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: RequestId::new(),
            call: tool_call(call_id),
        },
    });
    assert!(matches!(
        requested.as_slice(),
        [
            AgentEffect::Emit {
                event: AgentEvent::ToolCallRequested { .. }
            },
            AgentEffect::Emit {
                event: AgentEvent::StateChanged {
                    to: AgentStatus::Executing,
                    ..
                }
            },
            AgentEffect::ExecuteTool { .. }
        ]
    ));

    let completed = agent.apply(AgentCommand::ToolCompleted {
        call_id,
        result: ToolResult {
            call_id,
            output: serde_json::json!({"ok": true}),
            is_error: false,
            hints: Vec::new(),
        },
    });
    assert!(matches!(
        completed.as_slice(),
        [AgentEffect::Emit {
            event: AgentEvent::ToolCallCompleted { .. }
        }]
    ));
    let mut tool_turn = completed_result();
    tool_turn.finish_reason = "tool_use".into();
    let continuation = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result: tool_turn,
        },
    });
    assert!(matches!(
        continuation.as_slice(),
        [
            AgentEffect::Emit {
                event: AgentEvent::StateChanged {
                    from: AgentStatus::Executing,
                    to: AgentStatus::WaitingForBackend
                }
            },
            AgentEffect::ExecuteBackend { .. }
        ]
    ));
    assert!(agent.state.pending_tools.is_empty());
    assert!(matches!(
        agent.state.messages.last().unwrap().content[0],
        ContentBlock::ToolResult { .. }
    ));

    let finished = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result: completed_result(),
        },
    });
    assert!(matches!(
        finished.as_slice(),
        [
            AgentEffect::Emit {
                event: AgentEvent::StateChanged { .. }
            },
            AgentEffect::Emit {
                event: AgentEvent::Completed {
                    outcome: AgentOutcome::Success
                }
            },
            AgentEffect::FinishRun { .. }
        ]
    ));
    assert_eq!(agent.state.status, AgentStatus::Idle);
    assert!(agent.state.active_run.is_none());
}

#[test]
fn tool_use_completion_keeps_the_run_active() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    let call_id = ToolCallId::new();

    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: RequestId::new(),
            call: tool_call(call_id),
        },
    });

    let mut result = completed_result();
    result.finish_reason = "tool_use".into();
    let effects = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result,
        },
    });

    assert!(effects.is_empty());
    assert_eq!(agent.state.active_run, Some(run_id));
    assert_ne!(agent.state.status, AgentStatus::Idle);
    assert_eq!(agent.usage.records.len(), 1);
}

#[test]
fn cancel_stops_further_effects() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    let effects = agent.apply(AgentCommand::Cancel);
    assert!(effects.iter().any(
        |effect| matches!(effect, AgentEffect::CancelBackend { run_id: id } if *id == run_id)
    ));
    assert_eq!(agent.state.status, AgentStatus::Cancelled);
    assert!(agent.state.active_run.is_none());
    assert!(agent.apply(AgentCommand::Pause).is_empty());
}

#[test]
fn cancelling_active_run_preserves_admitted_follow_ups() {
    let mut agent = create_agent(PermissionMode::Allow);
    let cancelled_run = start(&mut agent);
    agent.apply(AgentCommand::FollowUp {
        input: UserInput {
            text: "continue after cancellation".into(),
            attachments: vec![],
        },
    });

    let effects = agent.apply(AgentCommand::Cancel);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        AgentEffect::CancelBackend { run_id } if *run_id == cancelled_run
    )));
    assert_eq!(agent.state.queued_inputs.len(), 1);

    let next_effects = agent.apply(AgentCommand::StartNextQueuedRun);
    assert!(next_effects.iter().any(|effect| matches!(
        effect,
        AgentEffect::ExecuteBackend { request }
            if matches!(
                &request.messages.last().expect("queued message").content[0],
                ContentBlock::Text { text } if text == "continue after cancellation"
            )
    )));
    assert!(agent.state.active_run.is_some());
    assert_eq!(agent.state.queued_inputs.len(), 0);
}

#[test]
fn follow_ups_are_admitted_fifo_and_start_after_completion() {
    let mut agent = create_agent(PermissionMode::Allow);
    let first_run = start(&mut agent);

    assert!(agent
        .apply(AgentCommand::FollowUp {
            input: UserInput {
                text: "second".into(),
                attachments: vec![]
            },
        })
        .is_empty());
    assert!(agent
        .apply(AgentCommand::FollowUp {
            input: UserInput {
                text: "third".into(),
                attachments: vec![]
            },
        })
        .is_empty());
    assert_eq!(agent.state.queued_inputs.len(), 2);
    assert_eq!(agent.state.messages.len(), 1);

    let first_completion = agent.apply(AgentCommand::BackendEvent {
        run_id: first_run,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result: completed_result(),
        },
    });
    assert!(matches!(
        first_completion.as_slice(),
        [
            AgentEffect::Emit {
                event: AgentEvent::StateChanged { .. }
            },
            AgentEffect::Emit {
                event: AgentEvent::Completed {
                    outcome: AgentOutcome::Success
                }
            },
            AgentEffect::FinishRun { .. }
        ]
    ));
    let second_start = agent.apply(AgentCommand::StartNextQueuedRun);
    assert!(second_start.iter().any(|effect| matches!(
        effect,
        AgentEffect::ExecuteBackend { request } if request.messages.last().is_some_and(|message| matches!(&message.content[0], ContentBlock::Text { text } if text == "second"))
    )));
    let second_run = agent.state.active_run.expect("second run starts");
    assert_ne!(first_run, second_run);
    assert_eq!(agent.state.queued_inputs.len(), 1);

    agent.apply(AgentCommand::BackendEvent {
        run_id: second_run,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result: completed_result(),
        },
    });
    let third_start = agent.apply(AgentCommand::StartNextQueuedRun);
    assert!(third_start
        .iter()
        .any(|effect| matches!(effect, AgentEffect::ExecuteBackend { .. })));
    assert!(agent.state.active_run.is_some());
    assert_eq!(agent.state.queued_inputs.len(), 0);
    assert!(
        matches!(&agent.state.messages.last().unwrap().content[0], ContentBlock::Text { text } if text == "third")
    );
}

#[test]
fn tool_failure_records_result_and_continues() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    let call_id = ToolCallId::new();
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: RequestId::new(),
            call: tool_call(call_id),
        },
    });
    let mut result = completed_result();
    result.finish_reason = "tool_use".into();
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result,
        },
    });
    let effects = agent.apply(AgentCommand::ToolFailed {
        call_id,
        error: ToolError::Timeout,
    });
    assert!(matches!(
        effects.as_slice(),
        [
            AgentEffect::Emit {
                event: AgentEvent::ToolCallCompleted { .. }
            },
            AgentEffect::Emit {
                event: AgentEvent::StateChanged {
                    from: AgentStatus::Executing,
                    to: AgentStatus::WaitingForBackend
                }
            },
            AgentEffect::ExecuteBackend { .. }
        ]
    ));
}

/// Runs one tool turn (request, backend turn end, then `outcome`) and returns
/// the effects of the tool result.
fn tool_turn(agent: &mut Agent, run_id: RunId, outcome: AgentCommand) -> Vec<AgentEffect> {
    let call_id = ToolCallId::new();
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: RequestId::new(),
            call: tool_call(call_id),
        },
    });
    let mut result = completed_result();
    result.finish_reason = "tool_use".into();
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result,
        },
    });
    match outcome {
        AgentCommand::ToolFailed { error, .. } => {
            agent.apply(AgentCommand::ToolFailed { call_id, error })
        }
        AgentCommand::ToolCompleted { result, .. } => {
            agent.apply(AgentCommand::ToolCompleted { call_id, result })
        }
        _ => unreachable!(),
    }
}

fn timeout_outcome() -> AgentCommand {
    AgentCommand::ToolFailed {
        call_id: ToolCallId::new(),
        error: ToolError::Timeout,
    }
}

#[test]
fn consecutive_tool_timeouts_fail_the_run() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    for _ in 0..MAX_CONSECUTIVE_TOOL_TIMEOUTS - 1 {
        tool_turn(&mut agent, run_id, timeout_outcome());
        assert_ne!(agent.state.status, AgentStatus::Failed);
    }
    tool_turn(&mut agent, run_id, timeout_outcome());
    assert_eq!(agent.state.status, AgentStatus::Failed);
    assert_eq!(
        agent.state.last_error.as_ref().unwrap().code,
        "TOOL_TIMEOUT"
    );
}

#[test]
fn a_successful_tool_result_resets_the_timeout_streak() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    for _ in 0..MAX_CONSECUTIVE_TOOL_TIMEOUTS - 1 {
        tool_turn(&mut agent, run_id, timeout_outcome());
    }
    tool_turn(
        &mut agent,
        run_id,
        AgentCommand::ToolCompleted {
            call_id: ToolCallId::new(),
            result: ToolResult {
                call_id: ToolCallId::new(),
                output: serde_json::json!("ok"),
                is_error: false,
                hints: Vec::new(),
            },
        },
    );
    for _ in 0..MAX_CONSECUTIVE_TOOL_TIMEOUTS - 1 {
        tool_turn(&mut agent, run_id, timeout_outcome());
    }
    assert_ne!(agent.state.status, AgentStatus::Failed);
}

#[test]
fn fast_tool_results_cannot_fan_out_concurrent_model_requests() {
    for permission in [PermissionMode::Allow, PermissionMode::Deny] {
        let mut agent = create_agent(permission.clone());
        let run_id = start(&mut agent);
        // Reproduces host-bridge delivery: each tool is fully answered before
        // the next ToolCallRequested from the same model turn arrives.
        for _ in 0..3 {
            let call_id = ToolCallId::new();
            let requested = agent.apply(AgentCommand::BackendEvent {
                run_id,
                event: ExecutionEvent::ToolCallRequested {
                    request_id: RequestId::new(),
                    call: tool_call(call_id),
                },
            });
            assert!(!requested
                .iter()
                .any(|effect| matches!(effect, AgentEffect::ExecuteBackend { .. })));
            if matches!(permission, PermissionMode::Allow) {
                let completed = agent.apply(AgentCommand::ToolCompleted {
                    call_id,
                    result: ToolResult {
                        call_id,
                        output: serde_json::json!("done"),
                        is_error: false,
                        hints: Vec::new(),
                    },
                });
                assert!(!completed
                    .iter()
                    .any(|effect| matches!(effect, AgentEffect::ExecuteBackend { .. })));
            }
        }
        let mut result = completed_result();
        result.finish_reason = "tool_use".into();
        let effects = agent.apply(AgentCommand::BackendEvent {
            run_id,
            event: ExecutionEvent::Completed {
                request_id: RequestId::new(),
                result,
            },
        });
        assert_eq!(
            effects
                .iter()
                .filter(|effect| matches!(effect, AgentEffect::ExecuteBackend { .. }))
                .count(),
            1
        );
        let request = effects
            .iter()
            .find_map(|effect| match effect {
                AgentEffect::ExecuteBackend { request } => Some(request),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            request
                .messages
                .iter()
                .filter(|message| message.role == MessageRole::Tool)
                .count(),
            3
        );
    }
}

#[test]
fn cancellation_wins_over_a_late_permission_approval() {
    let mut agent = create_agent(PermissionMode::Ask);
    let run_id = start(&mut agent);
    let call_id = ToolCallId::new();
    let requested = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: RequestId::new(),
            call: tool_call(call_id),
        },
    });
    let permission_id = requested
        .iter()
        .find_map(|effect| match effect {
            AgentEffect::RequestPermission { request } => Some(request.id),
            _ => None,
        })
        .expect("permission request");

    let cancelled = agent.apply(AgentCommand::Cancel);
    assert!(cancelled.iter().any(|effect| matches!(
        effect,
        AgentEffect::CancelTool { call_id: id } if *id == call_id
    )));
    assert_eq!(agent.state.status, AgentStatus::Cancelled);
    assert!(agent.state.pending_permissions.is_empty());
    assert!(agent.state.pending_tools.is_empty());

    let late = agent.apply(AgentCommand::PermissionResolved {
        id: permission_id,
        decision: PermissionDecision::Approved,
    });
    assert!(
        late.is_empty(),
        "late approval must not execute the cancelled tool"
    );
    assert_eq!(agent.state.status, AgentStatus::Cancelled);
}

#[test]
fn a_permission_decision_is_applied_at_most_once() {
    let mut agent = create_agent(PermissionMode::Ask);
    let run_id = start(&mut agent);
    let call_id = ToolCallId::new();
    let requested = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: RequestId::new(),
            call: tool_call(call_id),
        },
    });
    let permission_id = requested
        .iter()
        .find_map(|effect| match effect {
            AgentEffect::RequestPermission { request } => Some(request.id),
            _ => None,
        })
        .expect("permission request");

    let first = agent.apply(AgentCommand::PermissionResolved {
        id: permission_id,
        decision: PermissionDecision::Approved,
    });
    assert_eq!(
        first
            .iter()
            .filter(|effect| matches!(effect, AgentEffect::ExecuteTool { .. }))
            .count(),
        1
    );

    let duplicate = agent.apply(AgentCommand::PermissionResolved {
        id: permission_id,
        decision: PermissionDecision::Denied,
    });
    assert!(duplicate.is_empty(), "resolved permission IDs are consumed");
    assert_eq!(agent.state.status, AgentStatus::Executing);
    assert!(agent.state.pending_tools.contains_key(&call_id));
}

#[test]
fn child_commands_do_not_crash_parent_state() {
    let mut agent = create_agent(PermissionMode::Allow);
    let child = AgentId::new();
    agent.state.children.push(child);
    let effects = agent.apply(AgentCommand::ChildCompleted {
        agent_id: child,
        result: AgentResult {
            summary: "done".into(),
            usage: AgentUsageSummary::default(),
            gate_passed: None,
        },
    });
    assert!(agent.state.children.is_empty());
    assert!(matches!(
        effects[0],
        AgentEffect::Emit {
            event: AgentEvent::ChildAgentCompleted {
                outcome: AgentOutcome::Success,
                ..
            }
        }
    ));

    let failed_child = AgentId::new();
    agent.state.children.push(failed_child);
    let effects = agent.apply(AgentCommand::ChildFailed {
        agent_id: failed_child,
        error: AgentError {
            message: "failed".into(),
            code: "CHILD".into(),
            details: None,
        },
    });
    // The reason reaches the event, so a trace shows why the child failed.
    assert!(matches!(
        &effects[0],
        AgentEffect::Emit {
            event: AgentEvent::ChildAgentCompleted {
                outcome: AgentOutcome::Failed,
                error: Some(error),
                ..
            }
        } if error == "CHILD: failed"
    ));
    assert!(agent.state.children.is_empty());
    assert_eq!(agent.state.status, AgentStatus::Idle);
}

#[test]
fn pause_and_resume_cover_both_commands() {
    let mut agent = create_agent(PermissionMode::Allow);
    start(&mut agent);
    assert!(!agent.apply(AgentCommand::Pause).is_empty());
    assert_eq!(agent.state.status, AgentStatus::Paused);
    let effects = agent.apply(AgentCommand::Resume);
    assert_eq!(agent.state.status, AgentStatus::WaitingForBackend);
    assert!(effects
        .iter()
        .any(|effect| matches!(effect, AgentEffect::ExecuteBackend { .. })));
}

#[test]
fn backend_delta_usage_and_error_events_are_covered() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::TextDelta {
            request_id: RequestId::new(),
            delta: "hello".into(),
        },
    });
    assert_eq!(agent.state.status, AgentStatus::Streaming);
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ReasoningDelta {
            request_id: RequestId::new(),
            delta: "why".into(),
        },
    });
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::UsageUpdate {
            request_id: RequestId::new(),
            usage: ModelUsage::default(),
        },
    });
    assert_eq!(
        agent.usage.records.len(),
        0,
        "cumulative usage snapshots must not become request ledger records"
    );
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Error {
            request_id: RequestId::new(),
            error: rusty_protocol::backend::ExecutionError::Timeout,
        },
    });
    assert_eq!(agent.state.status, AgentStatus::Failed);
}

#[test]
fn non_delegatable_tool_rejected_for_child() {
    let allowed = ToolId::new();
    let blocked = ToolId::new();
    let capability = |id, name: &str, delegatable| ToolCapability {
        descriptor: ToolDescriptor {
            id,
            name: name.into(),
            description: name.into(),
            input_schema: serde_json::json!({}),
        },
        policy: ToolPolicy {
            permission: PermissionMode::Allow,
            enabled: true,
        },
        delegatable,
    };
    let capabilities = AgentCapabilities {
        tools: AgentToolset {
            tools: HashMap::from([
                (allowed, capability(allowed, "fs.read", true)),
                (blocked, capability(blocked, "shell.exec", false)),
            ]),
        },
        can_spawn_agents: true,
        max_child_depth: Some(2),
        workspace: WorkspaceCapabilities {
            can_read: true,
            can_write: false,
            can_search: false,
        },
        backend: BackendCapabilities::default(),
    };
    assert!(capabilities
        .derive_child_capabilities(&ToolInheritance::Subset(vec![allowed]))
        .is_ok());
    assert!(matches!(
        capabilities.derive_child_capabilities(&ToolInheritance::Subset(vec![allowed, blocked])),
        Err(CapabilityError::NotDelegatable(id)) if id == blocked
    ));
}

#[test]
fn unknown_usage_stays_none_through_a_full_run() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result: ExecutionResult {
                request_id: RequestId::new(),
                usage: ModelUsage {
                    input_tokens: UsageValue::new(None),
                    output_tokens: UsageValue::new(Some(0)),
                    ..Default::default()
                },
                cost: Cost::default(),
                finish_reason: "done".into(),
            },
        },
    });
    let usage = agent.usage.self_usage();
    assert!(usage.input_tokens.is_unknown());
    assert_eq!(usage.output_tokens.value(), Some(0));
}

/// M3: a runaway or adversarial backend stream must not grow an assistant
/// message's assembled text unbounded — `AgentState.messages` is held for
/// the run's (and, once persisted, the session's) entire lifetime.
#[test]
fn assistant_text_accumulation_is_capped_across_many_deltas() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);

    // Feed far more text than the cap across many separate deltas, the way
    // a real streaming backend would deliver it incrementally.
    let chunk = "x".repeat(64 * 1024);
    for _ in 0..100 {
        agent.apply(AgentCommand::BackendEvent {
            run_id,
            event: ExecutionEvent::TextDelta {
                request_id: RequestId::new(),
                delta: chunk.clone(),
            },
        });
    }

    let assistant_text: String = agent
        .state
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::Assistant)
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();

    // 100 * 64KiB = ~6.25MiB fed in, well past the 4MiB cap.
    const MAX_ASSISTANT_TEXT_BYTES: usize = 4 * 1024 * 1024;
    const MARKER: &str = "\n... (truncated, exceeds assistant message size limit)";
    assert!(
        assistant_text.len() <= MAX_ASSISTANT_TEXT_BYTES + MARKER.len(),
        "assembled assistant text must not exceed the cap plus marker, got {} bytes",
        assistant_text.len()
    );
    assert!(
        assistant_text.ends_with(MARKER),
        "truncated assistant text must carry an explicit marker"
    );
}

// ---------------------------------------------------------------------------
// M4: ConfigureExecution / ExecutionParams
// ---------------------------------------------------------------------------

#[test]
fn configure_execution_is_a_pure_state_mutation_with_no_effects() {
    let mut agent = create_agent(PermissionMode::Allow);
    let effects = agent.apply(AgentCommand::ConfigureExecution {
        params: rusty_protocol::backend::ExecutionParams {
            model: Some("claude-opus-4-20250514".to_string()),
            max_tokens: Some(8192),
            ..Default::default()
        },
    });
    assert!(
        effects.is_empty(),
        "ConfigureExecution must not produce effects"
    );
    assert_eq!(
        agent.state.execution_params.model.as_deref(),
        Some("claude-opus-4-20250514")
    );
    assert_eq!(agent.state.execution_params.max_tokens, Some(8192));
}

#[test]
fn configured_execution_params_reach_the_next_runs_execution_request() {
    let mut agent = create_agent(PermissionMode::Allow);
    agent.apply(AgentCommand::ConfigureExecution {
        params: rusty_protocol::backend::ExecutionParams {
            model: Some("gpt-4.1".to_string()),
            temperature: Some(0.3),
            extended_thinking: Some(true),
            ..Default::default()
        },
    });

    let effects = agent.apply(AgentCommand::StartRun {
        input: UserInput {
            text: "hello".into(),
            attachments: vec![],
        },
    });
    let request = effects
        .iter()
        .find_map(|effect| match effect {
            AgentEffect::ExecuteBackend { request } => Some(request),
            _ => None,
        })
        .expect("StartRun must produce an ExecuteBackend effect");

    assert_eq!(request.params.model.as_deref(), Some("gpt-4.1"));
    assert_eq!(request.params.temperature, Some(0.3));
    // The standalone `extended_thinking` bool mirrors `params.extended_thinking`
    // for source compatibility with existing readers.
    assert!(request.extended_thinking);
}

#[test]
fn configure_execution_mid_run_applies_to_the_next_model_request_of_that_run() {
    // Hosts rely on this to switch models between a run's model turns (e.g.
    // stepping up to a stronger model from inside a tool call).
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    let call_id = ToolCallId::new();
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: RequestId::new(),
            call: tool_call(call_id),
        },
    });
    let mut result = completed_result();
    result.finish_reason = "tool_use".into();
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result,
        },
    });

    // Sent while the tool is still pending, before its result.
    let configured = agent.apply(AgentCommand::ConfigureExecution {
        params: rusty_protocol::backend::ExecutionParams {
            model: Some("claude-opus-4-20250514".to_string()),
            ..Default::default()
        },
    });
    assert!(configured.is_empty());

    let effects = agent.apply(AgentCommand::ToolCompleted {
        call_id,
        result: ToolResult {
            call_id,
            output: serde_json::json!({"ok": true}),
            is_error: false,
            hints: Vec::new(),
        },
    });
    let request = effects
        .iter()
        .find_map(|effect| match effect {
            AgentEffect::ExecuteBackend { request } => Some(request),
            _ => None,
        })
        .expect("the finished tool must trigger the run's next model request");
    assert_eq!(request.run_id, run_id);
    assert_eq!(
        request.params.model.as_deref(),
        Some("claude-opus-4-20250514")
    );
}

#[test]
fn configure_execution_is_a_partial_update_that_preserves_unset_fields() {
    let mut agent = create_agent(PermissionMode::Allow);
    agent.apply(AgentCommand::ConfigureExecution {
        params: rusty_protocol::backend::ExecutionParams {
            model: Some("claude-sonnet-4-20250514".to_string()),
            max_tokens: Some(4096),
            ..Default::default()
        },
    });
    // Second update only changes temperature; model/max_tokens must survive.
    agent.apply(AgentCommand::ConfigureExecution {
        params: rusty_protocol::backend::ExecutionParams {
            temperature: Some(0.9),
            ..Default::default()
        },
    });

    assert_eq!(
        agent.state.execution_params.model.as_deref(),
        Some("claude-sonnet-4-20250514")
    );
    assert_eq!(agent.state.execution_params.max_tokens, Some(4096));
    assert_eq!(agent.state.execution_params.temperature, Some(0.9));
}

#[test]
fn default_execution_params_produce_the_prior_hardcoded_behavior() {
    // Before M4, extended_thinking was hardcoded false and no model/params
    // were ever forwarded. An agent that never receives ConfigureExecution
    // must reproduce exactly that behavior.
    let mut agent = create_agent(PermissionMode::Allow);
    let effects = agent.apply(AgentCommand::StartRun {
        input: UserInput {
            text: "hello".into(),
            attachments: vec![],
        },
    });
    let request = effects
        .iter()
        .find_map(|effect| match effect {
            AgentEffect::ExecuteBackend { request } => Some(request),
            _ => None,
        })
        .expect("StartRun must produce an ExecuteBackend effect");

    assert!(!request.extended_thinking);
    assert_eq!(
        request.params,
        rusty_protocol::backend::ExecutionParams::default()
    );
}

// ---------------------------------------------------------------------------
// M4: attachments
// ---------------------------------------------------------------------------

use rusty_protocol::commands::Attachment;

#[test]
fn image_attachment_becomes_a_real_content_block_not_silently_dropped() {
    let mut agent = create_agent(PermissionMode::Allow);
    agent.apply(AgentCommand::StartRun {
        input: UserInput {
            text: "what's in this image?".into(),
            attachments: vec![Attachment {
                mime_type: "image/png".to_string(),
                data: vec![1, 2, 3, 4],
            }],
        },
    });

    let message = &agent.state.messages[0];
    assert_eq!(
        message.content.len(),
        2,
        "text block + image block, nothing dropped"
    );
    assert!(
        matches!(&message.content[0], ContentBlock::Text { text } if text == "what's in this image?")
    );
    match &message.content[1] {
        ContentBlock::Image { mime_type, data } => {
            assert_eq!(mime_type, "image/png");
            assert_eq!(data, &vec![1, 2, 3, 4]);
        }
        other => panic!("expected an Image block, got {other:?}"),
    }
}

#[test]
fn non_image_attachment_becomes_a_visible_text_note_not_silently_dropped() {
    let mut agent = create_agent(PermissionMode::Allow);
    agent.apply(AgentCommand::StartRun {
        input: UserInput {
            text: "see attached".into(),
            attachments: vec![Attachment {
                mime_type: "application/pdf".to_string(),
                data: vec![0; 100],
            }],
        },
    });

    let message = &agent.state.messages[0];
    assert_eq!(message.content.len(), 2);
    assert!(matches!(
        &message.content[1],
        ContentBlock::Text { text } if text.contains("application/pdf") && text.contains("100 bytes")
    ));
}

#[test]
fn oversized_attachment_fails_the_run_instead_of_silently_truncating_image_bytes() {
    let mut agent = create_agent(PermissionMode::Allow);
    const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
    let effects = agent.apply(AgentCommand::StartRun {
        input: UserInput {
            text: "too big".into(),
            attachments: vec![Attachment {
                mime_type: "image/png".to_string(),
                data: vec![0; MAX_ATTACHMENT_BYTES + 1],
            }],
        },
    });

    assert_eq!(agent.state.status, AgentStatus::Failed);
    assert!(effects.iter().any(|effect| matches!(
        effect,
        AgentEffect::Emit { event: AgentEvent::Failed { error } } if error.code == "ATTACHMENT_TOO_LARGE"
    )));
}

// ---------------------------------------------------------------------------
// `UsageLedger::runs` (M4/M5 total_runs counter)
// ---------------------------------------------------------------------------

/// A successfully completed run increments `usage.runs`, and that count is
/// reflected in the very `FinishRun` effect the completing run itself emits
/// — not just visible to some later run.
#[test]
fn a_successful_run_increments_the_runs_counter_in_its_own_finish_effect() {
    let mut agent = create_agent(PermissionMode::Allow);
    assert_eq!(agent.usage.runs, 0);
    let run_id = start(&mut agent);

    let effects = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result: completed_result(),
        },
    });

    assert_eq!(agent.usage.runs, 1);
    let finish_usage = effects.iter().find_map(|effect| match effect {
        AgentEffect::FinishRun { result } => Some(result.usage.clone()),
        _ => None,
    });
    assert_eq!(
        finish_usage
            .expect("a successful run must emit FinishRun")
            .inclusive_usage
            .total_runs,
        1,
        "the completing run's own FinishRun effect must already report the incremented count"
    );
}

/// A run that fails validation before any backend request is ever made
/// still goes through `fail()` and so is still counted — see `UsageLedger::runs`'s
/// doc comment for why that's the accepted, documented definition.
#[test]
fn a_run_rejected_by_validation_is_still_counted() {
    let mut agent = create_agent(PermissionMode::Allow);
    const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
    agent.apply(AgentCommand::StartRun {
        input: UserInput {
            text: "too big".into(),
            attachments: vec![Attachment {
                mime_type: "image/png".to_string(),
                data: vec![0; MAX_ATTACHMENT_BYTES + 1],
            }],
        },
    });
    assert_eq!(agent.usage.runs, 1);
}

/// Cancellation does not emit `FinishRun` (see `Agent::cancel`'s doc
/// comment) and so does not increment `usage.runs` — a cancelled run is not
/// silently counted as a completed one.
#[test]
fn a_cancelled_run_does_not_increment_the_runs_counter() {
    let mut agent = create_agent(PermissionMode::Allow);
    start(&mut agent);
    let effects = agent.apply(AgentCommand::Cancel);
    assert_eq!(agent.usage.runs, 0);
    assert!(!effects
        .iter()
        .any(|effect| matches!(effect, AgentEffect::FinishRun { .. })));
}

/// Two runs in sequence each increment the counter exactly once — it is a
/// running total across the agent's lifetime, not a per-run flag.
#[test]
fn multiple_runs_accumulate_the_counter() {
    let mut agent = create_agent(PermissionMode::Allow);
    let first_run = start(&mut agent);
    agent.apply(AgentCommand::BackendEvent {
        run_id: first_run,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result: completed_result(),
        },
    });
    assert_eq!(agent.usage.runs, 1);

    let second_run = start(&mut agent);
    agent.apply(AgentCommand::BackendEvent {
        run_id: second_run,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result: completed_result(),
        },
    });
    assert_eq!(agent.usage.runs, 2);
}

fn text_delta(run_id: rusty_protocol::ids::RunId, delta: &str) -> AgentCommand {
    AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::TextDelta {
            request_id: RequestId::new(),
            delta: delta.into(),
        },
    }
}

fn reasoning_delta(run_id: rusty_protocol::ids::RunId, delta: &str) -> AgentCommand {
    AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ReasoningDelta {
            request_id: RequestId::new(),
            delta: delta.into(),
        },
    }
}

fn complete(agent: &mut Agent, run_id: rusty_protocol::ids::RunId) {
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Completed {
            request_id: RequestId::new(),
            result: completed_result(),
        },
    });
}

fn roles(agent: &Agent) -> Vec<MessageRole> {
    agent.state.messages.iter().map(|m| m.role).collect()
}

fn text_of(agent: &Agent, index: usize) -> String {
    agent.state.messages[index]
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// A follow-up run's answer must land *after* its user message, in a new
/// assistant message -- never be spliced onto the previous run's answer.
#[test]
fn a_second_runs_text_starts_a_new_assistant_message_after_the_new_user_turn() {
    let mut agent = create_agent(PermissionMode::Allow);
    let first = start(&mut agent);
    agent.apply(text_delta(first, "first answer"));
    complete(&mut agent, first);

    let second = start(&mut agent);
    agent.apply(text_delta(second, "second "));
    agent.apply(text_delta(second, "answer"));
    complete(&mut agent, second);

    assert_eq!(
        roles(&agent),
        vec![
            MessageRole::User,
            MessageRole::Assistant,
            MessageRole::User,
            MessageRole::Assistant
        ]
    );
    assert_eq!(text_of(&agent, 1), "first answer");
    assert_eq!(text_of(&agent, 3), "second answer");
}

/// Reasoning arrives before the first text delta on thinking models. The
/// message opened for the reasoning must be the one the text fills, not a
/// content-less sibling left ahead of it.
#[test]
fn reasoning_followed_by_text_produces_one_assistant_message() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    agent.apply(reasoning_delta(run_id, "thinking"));
    agent.apply(text_delta(run_id, "answer"));
    complete(&mut agent, run_id);

    assert_eq!(
        roles(&agent),
        vec![MessageRole::User, MessageRole::Assistant]
    );
    assert_eq!(text_of(&agent, 1), "answer");
    assert!(agent.state.messages.iter().all(|m| !m.content.is_empty()));
}

/// Reasoning followed directly by a tool call: the tool use goes into the
/// message the reasoning opened. Previously this left `assistant: []` in
/// the transcript, which Cohere rejects on the next request with "must have
/// non-empty content or tool calls".
#[test]
fn reasoning_followed_by_a_tool_call_leaves_no_empty_assistant_message() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    agent.apply(reasoning_delta(run_id, "thinking"));
    let call_id = ToolCallId::new();
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: RequestId::new(),
            call: tool_call(call_id),
        },
    });

    assert_eq!(
        roles(&agent),
        vec![MessageRole::User, MessageRole::Assistant]
    );
    assert!(matches!(
        agent.state.messages[1].content.as_slice(),
        [ContentBlock::ToolUse { call }] if call.id == call_id
    ));
}

/// A turn that produced nothing but reasoning ends with the empty message
/// removed, so the next request never carries it.
#[test]
fn a_reasoning_only_turn_does_not_persist_an_empty_assistant_message() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    agent.apply(reasoning_delta(run_id, "thinking"));
    assert_eq!(agent.state.messages.len(), 2, "reasoning opens a message");
    complete(&mut agent, run_id);
    assert_eq!(roles(&agent), vec![MessageRole::User]);

    // Same for a turn that fails mid-way.
    let run_id = start(&mut agent);
    agent.apply(reasoning_delta(run_id, "thinking"));
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Error {
            request_id: RequestId::new(),
            error: rusty_protocol::backend::ExecutionError::Timeout,
        },
    });
    assert_eq!(roles(&agent), vec![MessageRole::User, MessageRole::User]);
}

/// Text that announces a tool call and the tool call itself keep their
/// separate messages: the tool-use message is never merged into text.
#[test]
fn text_then_tool_call_keeps_the_tool_use_in_its_own_message() {
    let mut agent = create_agent(PermissionMode::Allow);
    let run_id = start(&mut agent);
    agent.apply(text_delta(run_id, "Let me check."));
    let call_id = ToolCallId::new();
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::ToolCallRequested {
            request_id: RequestId::new(),
            call: tool_call(call_id),
        },
    });
    assert_eq!(
        roles(&agent),
        vec![
            MessageRole::User,
            MessageRole::Assistant,
            MessageRole::Assistant
        ]
    );
    assert_eq!(text_of(&agent, 1), "Let me check.");
    assert!(matches!(
        agent.state.messages[2].content.as_slice(),
        [ContentBlock::ToolUse { .. }]
    ));
}

#[test]
fn usage_snapshots_name_the_model_the_agent_runs_on() {
    let mut agent = create_agent(PermissionMode::Allow);
    agent.apply(AgentCommand::ConfigureExecution {
        params: rusty_protocol::backend::ExecutionParams {
            model: Some("claude-haiku-4-5".to_string()),
            ..Default::default()
        },
    });
    let run_id = start(&mut agent);
    let effects = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::UsageUpdate {
            request_id: RequestId::new(),
            usage: ModelUsage::default(),
        },
    });
    let model = effects.iter().find_map(|effect| match effect {
        AgentEffect::Emit {
            event: AgentEvent::UsageUpdated { usage },
        } => Some(usage.model.clone()),
        _ => None,
    });
    assert_eq!(model, Some(Some("claude-haiku-4-5".to_string())));
}
