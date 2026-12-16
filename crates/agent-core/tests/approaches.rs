//! Approach guides through the deterministic agent state machine: which
//! moments deliver a guide, where it goes, once per run, within the budget,
//! and what is reported when the run ends.

mod supervised;

use rusty_protocol::approaches::{
    ApproachGuide, ApproachIndex, ApproachSettings, ApproachSource, ApproachTrigger,
    DeliveryTrigger, RunOutcomeKind, WithheldReason,
};
use rusty_protocol::messages::MessageRole;
use rusty_protocol::tools::ToolHint;
use supervised::*;

fn guide(id: &str, priority: i32, triggers: &[&str]) -> ApproachGuide {
    ApproachGuide {
        id: id.into(),
        version: 1,
        title: format!("Title of {id}"),
        use_when: format!("When {id} applies"),
        triggers: triggers
            .iter()
            .map(|trigger| trigger.parse::<ApproachTrigger>().unwrap())
            .collect(),
        languages: Vec::new(),
        paths: Vec::new(),
        priority,
        source: ApproachSource::Bundled,
        body: format!("Steps of {id}."),
        tokens: 5,
        hash: format!("hash-{id}"),
    }
}

fn index(guides: Vec<ApproachGuide>, settings: ApproachSettings) -> ApproachIndex {
    ApproachIndex { guides, settings }
}

/// An agent with the tools these tests call and the given profile
/// `supervision` and guides.
fn guided(supervision: Value, catalog: ApproachIndex) -> Agent {
    let mut agent = agent(supervision);
    for name in ["run_check", "approach_load"] {
        let id = ToolId::new();
        agent.capabilities.tools.tools.insert(
            id,
            ToolCapability {
                descriptor: ToolDescriptor {
                    id,
                    name: name.into(),
                    description: name.into(),
                    input_schema: json!({"type": "object"}),
                },
                policy: ToolPolicy {
                    permission: PermissionMode::Allow,
                    enabled: true,
                },
                delegatable: true,
            },
        );
    }
    agent.apply(AgentCommand::SetApproaches {
        index: catalog,
        problems: Vec::new(),
        step: None,
    });
    agent
}

fn failing_check(agent: &mut Agent, run_id: RunId) -> (ToolCallId, Vec<AgentEffect>) {
    call(
        agent,
        run_id,
        "run_check",
        json!({"command": "cargo test"}),
        json!("test failed: 2 errors"),
        true,
    )
}

fn delivered(effects: &[AgentEffect]) -> Vec<(String, DeliveryTrigger, String)> {
    events(effects)
        .into_iter()
        .filter_map(|event| match event {
            AgentEvent::ApproachGuideDelivered {
                id,
                trigger,
                detail,
                ..
            } => Some((id.clone(), *trigger, detail.clone())),
            _ => None,
        })
        .collect()
}

fn complete_with_hints(
    agent: &mut Agent,
    call_id: ToolCallId,
    output: Value,
    hints: Vec<ToolHint>,
) -> Vec<AgentEffect> {
    agent.apply(AgentCommand::ToolCompleted {
        call_id,
        result: ToolResult {
            call_id,
            output,
            is_error: false,
            hints,
        },
    })
}

fn edit_with_violation(
    agent: &mut Agent,
    run_id: RunId,
    path: &str,
    rule: &str,
) -> (ToolCallId, Vec<AgentEffect>) {
    let (id, mut effects) = tool(agent, run_id, "edit_file", json!({ "path": path }));
    effects.extend(end_turn_with(agent, run_id, "tool_use", 1_000));
    effects.extend(complete_with_hints(
        agent,
        id,
        json!("edited"),
        vec![ToolHint::GuidelineViolation {
            rule: rule.into(),
            path: path.into(),
            severity: "warning".into(),
        }],
    ));
    (id, effects)
}

fn answer(agent: &mut Agent, run_id: RunId, text: &str) -> Vec<AgentEffect> {
    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::TextDelta {
            request_id: RequestId::new(),
            delta: text.into(),
        },
    });
    end_turn_with(agent, run_id, "end_turn", 1_000)
}

fn debug_index() -> ApproachIndex {
    index(
        vec![guide(
            "debug-check",
            60,
            &["signal:checks_without_progress"],
        )],
        ApproachSettings::default(),
    )
}

#[test]
fn a_signal_delivers_its_guide_on_the_result_even_with_the_monitor_off() {
    let mut agent = guided(Value::Null, debug_index());
    let (run_id, started) = start(&mut agent);
    let ready: Vec<_> = events(&started)
        .into_iter()
        .filter(|event| matches!(event, AgentEvent::ApproachCatalogReady { guides: 1, .. }))
        .collect();
    assert_eq!(ready.len(), 1, "the run announces its catalog");
    let system_prompt = request(&started).unwrap().system_prompt.clone();

    let mut found = None;
    for _ in 0..4 {
        let (id, effects) = failing_check(&mut agent, run_id);
        assert!(signals(&effects).is_empty(), "the monitor stays silent");
        if !delivered(&effects).is_empty() {
            found = Some((id, effects));
            break;
        }
    }
    let (id, effects) = found.expect("the fourth failed check delivers the guide");
    assert_eq!(
        delivered(&effects),
        vec![(
            "debug-check".to_string(),
            DeliveryTrigger::Signal,
            "checks_without_progress".to_string()
        )]
    );
    let text = result_text(&agent.state.messages, id);
    assert!(
        text.contains("[approach guide: debug-check v1, because: checks_without_progress]\nSteps of debug-check."),
        "{text}"
    );
    assert!(!text.contains("[supervisor]"), "no monitor note: {text}");

    // C20: the guide is in the conversation; the prefix is unchanged.
    let next = request(&effects).expect("the run goes on");
    assert_eq!(next.system_prompt, system_prompt);
}

#[test]
fn a_guide_is_delivered_once_per_run_and_again_in_the_next_run() {
    let mut agent = guided(Value::Null, debug_index());
    let (run_id, _) = start(&mut agent);
    let mut count = 0;
    for _ in 0..8 {
        count += delivered(&failing_check(&mut agent, run_id).1).len();
    }
    assert_eq!(count, 1, "the advise level does not deliver it again (C21)");
    answer(&mut agent, run_id, "Fixed.");

    let (run_id, _) = start(&mut agent);
    let mut count = 0;
    for _ in 0..4 {
        count += delivered(&failing_check(&mut agent, run_id).1).len();
    }
    assert_eq!(count, 1, "a new run gets it again");
}

#[test]
fn the_best_guide_goes_and_the_others_are_named() {
    let mut agent = guided(
        Value::Null,
        index(
            vec![
                guide("low", 40, &["signal:checks_without_progress"]),
                guide("high", 60, &["signal:checks_without_progress"]),
            ],
            ApproachSettings::default(),
        ),
    );
    let (run_id, _) = start(&mut agent);
    let mut text = String::new();
    for _ in 0..4 {
        let (id, effects) = failing_check(&mut agent, run_id);
        if !delivered(&effects).is_empty() {
            text = result_text(&agent.state.messages, id);
        }
    }
    assert!(text.contains("[approach guide: high v1"), "{text}");
    assert!(
        text.contains("Also matching: low (approach_load to read it)."),
        "{text}"
    );
    assert!(!text.contains("Steps of low."));
}

#[test]
fn with_host_delivery_off_nothing_is_triggered_but_loads_still_count() {
    let settings = ApproachSettings {
        host_delivery: false,
        ..ApproachSettings::default()
    };
    let mut agent = guided(
        Value::Null,
        index(
            vec![guide(
                "debug-check",
                60,
                &["signal:checks_without_progress"],
            )],
            settings,
        ),
    );
    let (run_id, _) = start(&mut agent);
    for _ in 0..6 {
        assert!(delivered(&failing_check(&mut agent, run_id).1).is_empty());
    }
    assert_eq!(
        agent.state.behavior.run.monitor,
        Default::default(),
        "the monitor does not count for guides when host delivery is off"
    );

    let (id, mut effects) = tool(
        &mut agent,
        run_id,
        "approach_load",
        json!({"id": "debug-check"}),
    );
    effects.extend(end_turn_with(&mut agent, run_id, "tool_use", 1_000));
    effects.extend(complete_with_hints(
        &mut agent,
        id,
        json!({"id": "debug-check", "version": 1, "text": "Steps of debug-check."}),
        vec![ToolHint::ApproachDelivered {
            id: "debug-check".into(),
            version: 1,
            condensed: false,
        }],
    ));
    assert_eq!(
        delivered(&effects),
        vec![(
            "debug-check".to_string(),
            DeliveryTrigger::Model,
            String::new()
        )]
    );
}

#[test]
fn a_second_load_of_a_delivered_guide_gets_a_note_and_does_not_run() {
    let mut agent = guided(Value::Null, debug_index());
    let (run_id, _) = start(&mut agent);
    for _ in 0..4 {
        failing_check(&mut agent, run_id);
    }
    let (id, effects) = tool(
        &mut agent,
        run_id,
        "approach_load",
        json!({"id": "debug-check"}),
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, AgentEffect::ExecuteTool { .. })),
        "the load is answered without running"
    );
    let text = result_text(&agent.state.messages, id);
    assert!(text.contains("\"status\":\"already_delivered\""), "{text}");
    assert!(text.contains("\"version\":1"), "{text}");
    assert!(!text.contains("Steps of debug-check."));
}

#[test]
fn the_budget_withholds_a_host_delivery_with_one_note_but_loads_are_answered() {
    let settings = ApproachSettings {
        max_host_deliveries: 0,
        ..ApproachSettings::default()
    };
    let mut agent = guided(
        Value::Null,
        index(
            vec![guide(
                "debug-check",
                60,
                &["signal:checks_without_progress"],
            )],
            settings,
        ),
    );
    let (run_id, _) = start(&mut agent);
    let mut withheld = Vec::new();
    let mut notes = 0;
    for _ in 0..8 {
        let (id, effects) = failing_check(&mut agent, run_id);
        assert!(delivered(&effects).is_empty());
        withheld.extend(
            events(&effects)
                .into_iter()
                .filter_map(|event| match event {
                    AgentEvent::ApproachGuideWithheld { id, reason, .. } => {
                        Some((id.clone(), *reason))
                    }
                    _ => None,
                }),
        );
        let text = result_text(&agent.state.messages, id);
        if text.contains("[approach guide debug-check matches, but this run's guide budget is used")
        {
            notes += 1;
        }
    }
    assert_eq!(
        withheld,
        vec![("debug-check".into(), WithheldReason::Budget)]
    );
    assert_eq!(notes, 1);

    // A model load over budget is still answered and counted (C22).
    let (id, mut effects) = tool(
        &mut agent,
        run_id,
        "approach_load",
        json!({"id": "debug-check"}),
    );
    assert!(effects
        .iter()
        .any(|effect| matches!(effect, AgentEffect::ExecuteTool { .. })));
    effects.extend(end_turn_with(&mut agent, run_id, "tool_use", 1_000));
    effects.extend(complete_with_hints(
        &mut agent,
        id,
        json!({"id": "debug-check", "version": 1, "text": "Steps of debug-check."}),
        vec![ToolHint::ApproachDelivered {
            id: "debug-check".into(),
            version: 1,
            condensed: false,
        }],
    ));
    assert_eq!(delivered(&effects).len(), 1);
    assert!(agent.state.behavior.run.approaches.tokens_used > 0);
}

#[test]
fn the_token_budget_withholds_a_guide_that_does_not_fit() {
    let settings = ApproachSettings {
        max_tokens: 10,
        ..ApproachSettings::default()
    };
    let mut agent = guided(
        Value::Null,
        index(
            vec![guide(
                "debug-check",
                60,
                &["signal:checks_without_progress"],
            )],
            settings,
        ),
    );
    let (run_id, _) = start(&mut agent);
    let mut withheld = 0;
    for _ in 0..4 {
        let effects = failing_check(&mut agent, run_id).1;
        assert!(delivered(&effects).is_empty());
        withheld += events(&effects)
            .into_iter()
            .filter(|event| matches!(event, AgentEvent::ApproachGuideWithheld { .. }))
            .count();
    }
    assert_eq!(withheld, 1);
}

#[test]
fn a_rule_broken_again_in_the_same_file_delivers_its_guide_once() {
    let mut limits = guide("split-long-method", 50, &["guideline:limits"]);
    limits.languages = vec!["rust".into()];
    let mut agent = guided(
        Value::Null,
        index(vec![limits], ApproachSettings::default()),
    );
    let (run_id, _) = start(&mut agent);

    let (_, effects) = edit_with_violation(&mut agent, run_id, "src/a.rs", "limits");
    assert!(
        delivered(&effects).is_empty(),
        "the first violation delivers nothing"
    );
    let (_, effects) = edit_with_violation(&mut agent, run_id, "src/b.rs", "limits");
    assert!(
        delivered(&effects).is_empty(),
        "another file is a first violation"
    );
    let (_, effects) = edit_with_violation(&mut agent, run_id, "src/a.rs", "naming");
    assert!(
        delivered(&effects).is_empty(),
        "another rule is a first violation"
    );

    let (id, effects) = edit_with_violation(&mut agent, run_id, "src/a.rs", "limits");
    assert_eq!(
        delivered(&effects),
        vec![(
            "split-long-method".to_string(),
            DeliveryTrigger::Guideline,
            "limits in src/a.rs".to_string()
        )]
    );
    assert!(result_text(&agent.state.messages, id).contains("Steps of split-long-method."));
    let (_, effects) = edit_with_violation(&mut agent, run_id, "src/a.rs", "limits");
    assert!(delivered(&effects).is_empty(), "delivered once");
}

#[test]
fn a_guide_out_of_the_files_scope_is_not_delivered() {
    let mut limits = guide("split-long-method", 50, &["guideline:limits"]);
    limits.languages = vec!["typescript".into()];
    let mut agent = guided(
        Value::Null,
        index(vec![limits], ApproachSettings::default()),
    );
    let (run_id, _) = start(&mut agent);
    edit_with_violation(&mut agent, run_id, "src/a.rs", "limits");
    let (_, effects) = edit_with_violation(&mut agent, run_id, "src/a.rs", "limits");
    assert!(delivered(&effects).is_empty());
}

#[test]
fn an_answer_that_is_not_done_gets_its_guide_when_it_is_sent_back() {
    let mut agent = guided(
        json!({ "monitor": true }),
        index(
            vec![guide("finish-the-task", 50, &["signal:final_not_done"])],
            ApproachSettings::default(),
        ),
    );
    let (run_id, _) = start(&mut agent);
    let effects = answer(
        &mut agent,
        run_id,
        "Nothing changed yet.\n\nStatus: checkpoint — the change is large",
    );
    assert!(
        delivered(&effects).is_empty(),
        "nothing goes until a message does"
    );
    let review = effects
        .iter()
        .find_map(|effect| match effect {
            AgentEffect::Advise { request } => Some(request.clone()),
            _ => None,
        })
        .expect("a blocking review");
    let effects = agent.apply(AgentCommand::AdviceReady {
        run_id: review.run_id,
        attempt: review.attempt,
        advice: Advice {
            verdict: AdviceVerdict::Steer,
            message: "Keep going.".into(),
        },
        usage: None,
    });
    assert_eq!(
        delivered(&effects),
        vec![(
            "finish-the-task".to_string(),
            DeliveryTrigger::Signal,
            "final_not_done".to_string()
        )]
    );
    let last = agent.state.messages.last().unwrap();
    assert_eq!(last.role, MessageRole::User);
    let text: String = last
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(text.contains("[approach guide: finish-the-task v1, because: final_not_done]"));
}

#[test]
fn outcomes_report_each_delivery_when_the_run_ends() {
    let mut agent = guided(Value::Null, debug_index());
    let (run_id, _) = start(&mut agent);
    for _ in 0..4 {
        failing_check(&mut agent, run_id);
    }
    failing_check(&mut agent, run_id);
    call(
        &mut agent,
        run_id,
        "run_check",
        json!({"command": "cargo test"}),
        json!("ok"),
        false,
    );
    let effects = answer(&mut agent, run_id, "Fixed.\n\nStatus: done");
    let outcomes: Vec<_> = events(&effects)
        .into_iter()
        .filter_map(|event| match event {
            AgentEvent::ApproachGuideOutcome {
                id,
                outcome,
                failed_checks_after,
                hash,
                ..
            } => Some((id.clone(), *outcome, *failed_checks_after, hash.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        outcomes,
        vec![(
            "debug-check".into(),
            RunOutcomeKind::Passed,
            1,
            "hash-debug-check".into()
        )]
    );
}

#[test]
fn a_run_that_ends_not_done_counts_as_stalled() {
    let mut agent = guided(Value::Null, debug_index());
    let (run_id, _) = start(&mut agent);
    for _ in 0..4 {
        failing_check(&mut agent, run_id);
    }
    let effects = answer(&mut agent, run_id, "Status: blocked — cannot fix the test");
    let outcomes: Vec<_> = events(&effects)
        .into_iter()
        .filter_map(|event| match event {
            AgentEvent::ApproachGuideOutcome { outcome, .. } => Some(*outcome),
            _ => None,
        })
        .collect();
    assert_eq!(outcomes, vec![RunOutcomeKind::Stalled]);
}

#[test]
fn the_ledger_survives_a_save_and_restore() {
    let mut agent = guided(Value::Null, debug_index());
    let (run_id, _) = start(&mut agent);
    for _ in 0..4 {
        failing_check(&mut agent, run_id);
    }
    let counters = &agent.state.behavior.run;
    assert_eq!(counters.approaches.delivered.len(), 1);
    let saved = serde_json::to_value(counters).unwrap();
    let restored: rusty_agent_core::behavior::RunCounters = serde_json::from_value(saved).unwrap();
    assert_eq!(&restored, counters);

    // Older saved state without the ledger still loads.
    let mut old = serde_json::to_value(counters).unwrap();
    old.as_object_mut().unwrap().remove("approaches");
    let restored: rusty_agent_core::behavior::RunCounters = serde_json::from_value(old).unwrap();
    assert!(restored.approaches.delivered.is_empty());
}

#[test]
fn a_catalog_sent_during_a_run_applies_to_the_next_run() {
    let mut agent = guided(Value::Null, debug_index());
    let (run_id, _) = start(&mut agent);
    agent.apply(AgentCommand::SetApproaches {
        index: ApproachIndex::default(),
        problems: Vec::new(),
        step: None,
    });
    let mut count = 0;
    for _ in 0..4 {
        count += delivered(&failing_check(&mut agent, run_id).1).len();
    }
    assert_eq!(count, 1, "the run keeps the catalog it started with");
    answer(&mut agent, run_id, "Fixed.");
    let (run_id, _) = start(&mut agent);
    for _ in 0..4 {
        assert!(delivered(&failing_check(&mut agent, run_id).1).is_empty());
    }
}

#[test]
fn parent_and_child_each_get_a_guide_once() {
    let mut parent = guided(Value::Null, debug_index());
    // A spawned child starts with its parent's index (see the runtime's
    // `child_agent`) and a ledger of its own.
    let mut child = guided(Value::Null, ApproachIndex::default());
    child.state.approaches.pending = None;
    child.state.approaches.index = parent.state.approaches.pending.clone().unwrap().0;
    for agent in [&mut parent, &mut child] {
        let (run_id, _) = start(agent);
        let mut count = 0;
        for _ in 0..4 {
            count += delivered(&failing_check(agent, run_id).1).len();
        }
        assert_eq!(count, 1);
    }
}

#[test]
fn step_guides_count_as_delivered_outside_the_budget() {
    let settings = ApproachSettings {
        max_host_deliveries: 1,
        ..ApproachSettings::default()
    };
    let mut agent = guided(Value::Null, ApproachIndex::default());
    agent.apply(AgentCommand::SetApproaches {
        index: index(
            vec![
                guide("debug-check", 60, &["signal:checks_without_progress"]),
                guide("other", 50, &["guideline:limits"]),
            ],
            settings,
        ),
        problems: Vec::new(),
        step: Some(rusty_protocol::approaches::StepGuides {
            step: "build".into(),
            ids: vec!["debug-check".into(), "missing".into()],
        }),
    });
    let (run_id, started) = start(&mut agent);
    assert_eq!(
        delivered(&started),
        vec![(
            "debug-check".to_string(),
            DeliveryTrigger::Step,
            "build".to_string()
        )]
    );
    assert!(events(&started).iter().any(|event| matches!(
        event,
        AgentEvent::ApproachGuideWithheld { id, reason: WithheldReason::UnknownId, .. } if id == "missing"
    )));
    let ledger = &agent.state.behavior.run.approaches;
    assert_eq!((ledger.host_deliveries, ledger.tokens_used), (0, 0));

    // The trigger does not send it again; the host budget is still free.
    for _ in 0..6 {
        assert!(delivered(&failing_check(&mut agent, run_id).1).is_empty());
    }
    edit_with_violation(&mut agent, run_id, "src/a.rs", "limits");
    let (_, effects) = edit_with_violation(&mut agent, run_id, "src/a.rs", "limits");
    assert_eq!(
        delivered(&effects).len(),
        1,
        "the budget was not used by the step guide"
    );

    let (id, _) = tool(
        &mut agent,
        run_id,
        "approach_load",
        json!({"id": "debug-check"}),
    );
    assert!(result_text(&agent.state.messages, id).contains("already_delivered"));
}

fn start_with(agent: &mut Agent, text: &str) -> (RunId, Vec<AgentEffect>) {
    let effects = agent.apply(AgentCommand::StartRun {
        input: UserInput {
            text: text.into(),
            attachments: vec![],
        },
    });
    let run_id = request(&effects).expect("first request").run_id;
    (run_id, effects)
}

fn task_index() -> ApproachIndex {
    index(
        vec![
            guide("tests", 50, &["task:add tests", "task:coverage"]),
            guide("perf", 55, &["task:slow"]),
            guide("bug", 60, &["task:bug", "task:doesn't work"]),
            guide("debug-check", 70, &["signal:checks_without_progress"]),
        ],
        ApproachSettings::default(),
    )
}

#[test]
fn the_request_delivers_the_guide_its_task_phrases_match_best() {
    let mut agent = guided(Value::Null, task_index());
    let (_, started) = start_with(
        &mut agent,
        "Please ADD TESTS for the parser and raise its coverage; it is a bit slow too.",
    );
    assert_eq!(
        delivered(&started),
        vec![(
            "tests".to_string(),
            DeliveryTrigger::Task,
            "the request mentions \"add tests\", \"coverage\"".to_string()
        )],
        "two phrases beat one with a higher priority"
    );
    let user = agent
        .state
        .messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::User)
        .unwrap();
    let text: String = user
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.starts_with("Please ADD TESTS"), "{text}");
    assert!(
        text.contains("[approach guide: tests v1, because: the request mentions")
            && text.contains("Also matching: perf (approach_load to read it)."),
        "{text}"
    );
    assert_eq!(agent.state.behavior.run.approaches.host_deliveries, 1);
}

#[test]
fn a_request_without_task_phrases_gets_no_guide() {
    let mut agent = guided(Value::Null, task_index());
    let (_, started) = start_with(
        &mut agent,
        "Rename the button label to Save and debug the latest build",
    );
    assert!(delivered(&started).is_empty());
}

#[test]
fn a_task_guide_is_not_sent_again_later_in_the_conversation() {
    let mut agent = guided(Value::Null, task_index());
    let (run_id, started) = start_with(&mut agent, "The export doesn\u{2019}t work");
    assert_eq!(delivered(&started)[0].0, "bug");
    answer(&mut agent, run_id, "Fixed it.");

    let (run_id, again) = start_with(&mut agent, "There is another bug in the import");
    assert!(delivered(&again).is_empty(), "already in the conversation");
    answer(&mut agent, run_id, "Fixed that too.");
    let (_, other) = start_with(&mut agent, "and now the page is slow");
    assert_eq!(delivered(&other)[0].0, "perf");
}

#[test]
fn a_step_that_names_its_guides_gets_no_task_guide() {
    let mut agent = guided(Value::Null, ApproachIndex::default());
    agent.apply(AgentCommand::SetApproaches {
        index: task_index(),
        problems: Vec::new(),
        step: Some(rusty_protocol::approaches::StepGuides {
            step: "write-tests".into(),
            ids: vec!["debug-check".into()],
        }),
    });
    let (_, started) = start_with(&mut agent, "Add tests for the parser.");
    assert_eq!(
        delivered(&started),
        vec![(
            "debug-check".to_string(),
            DeliveryTrigger::Step,
            "write-tests".to_string()
        )]
    );
}

#[test]
fn with_host_delivery_off_the_request_brings_no_guide() {
    let mut catalog = task_index();
    catalog.settings.host_delivery = false;
    let mut agent = guided(Value::Null, catalog);
    let (_, started) = start_with(&mut agent, "add tests please");
    assert!(delivered(&started).is_empty());
}
