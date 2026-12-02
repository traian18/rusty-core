//! The run monitor (`supervision.monitor`) driven through the deterministic
//! agent state machine: the notes the model reads and the signals the host gets.

mod supervised;

use supervised::*;

#[test]
fn rereading_a_file_is_noted_on_the_result_and_announced() {
    let mut agent = agent(json!({ "monitor": true }));
    let (run_id, _) = start(&mut agent);
    let mut all = Vec::new();
    let mut last = None;
    for line in 0..12 {
        let (id, effects) = call(
            &mut agent,
            run_id,
            "read_file",
            json!({"path": "src/a.rs", "start_line": line}),
            json!("text"),
            false,
        );
        all.extend(effects);
        last = Some(id);
    }
    assert_eq!(signals(&all), vec![sig("reads_of_one_file", "note", false)]);
    let text = result_text(&agent.state.messages, last.unwrap());
    assert!(
        text.contains("[supervisor] You have read src/a.rs 12 times"),
        "{text}"
    );
}

#[test]
fn a_dropped_plan_and_an_answer_that_is_not_done_are_decision_points() {
    let mut agent = agent(json!({ "monitor": true }));
    let (run_id, _) = start(&mut agent);
    let plan = |statuses: [&str; 3]| json!({ "todos": statuses.iter().enumerate().map(|(i, s)| json!({"content": format!("step {i}"), "status": s})).collect::<Vec<_>>() });
    let (_, effects) = call(
        &mut agent,
        run_id,
        "update_todos",
        plan(["in_progress", "pending", "pending"]),
        json!("ok"),
        false,
    );
    assert!(signals(&effects).is_empty());
    let (id, effects) = call(
        &mut agent,
        run_id,
        "update_todos",
        plan(["cancelled", "cancelled", "cancelled"]),
        json!("ok"),
        false,
    );
    assert_eq!(
        signals(&effects),
        vec![sig("todos_cancelled", "advise", true)]
    );
    assert!(
        !result_text(&agent.state.messages, id).contains("[supervisor]"),
        "decision points add no note"
    );

    agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::TextDelta {
            request_id: RequestId::new(),
            delta: "Nothing changed.\n\n**Status:** checkpoint — the build step is too large"
                .into(),
        },
    });
    let effects = end_turn_with(&mut agent, run_id, "end_turn", 1_000);
    assert_eq!(
        signals(&effects),
        vec![sig("final_not_done", "advise", true)]
    );
}

#[test]
fn tokens_without_an_edit_are_counted_once_per_request() {
    let mut agent = agent(json!({ "monitor": true }));
    let (run_id, _) = start(&mut agent);
    let mut all = Vec::new();
    for _ in 0..4 {
        let (id, mut effects) = tool(
            &mut agent,
            run_id,
            "read_file",
            json!({"path": format!("{}", all.len())}),
        );
        // A running total repeated by the provider is not counted again.
        effects.extend(agent.apply(AgentCommand::BackendEvent {
            run_id,
            event: ExecutionEvent::UsageUpdate {
                request_id: RequestId::new(),
                usage: usage(600_000),
            },
        }));
        effects.extend(end_turn_with(&mut agent, run_id, "tool_use", 600_000));
        effects.extend(complete(&mut agent, id, json!("text"), false));
        all.extend(effects);
    }
    assert_eq!(
        signals(&all),
        vec![
            sig("tokens_since_edit", "note", false),
            sig("tokens_since_edit", "advise", false)
        ]
    );
}

#[test]
fn without_the_setting_the_monitor_is_silent() {
    let mut agent = agent(Value::Null);
    let (run_id, _) = start(&mut agent);
    let mut all = Vec::new();
    for _ in 0..30 {
        all.extend(
            call(
                &mut agent,
                run_id,
                "edit_file",
                json!({"path": "a.rs"}),
                json!({"error": "no match"}),
                true,
            )
            .1,
        );
    }
    assert!(signals(&all).is_empty());
}

#[test]
fn cached_input_counts_when_the_provider_reports_it_apart() {
    let mut agent = agent(json!({ "monitor": true }));
    let (run_id, _) = start(&mut agent);
    let (id, _) = tool(&mut agent, run_id, "read_file", json!({"path": "a.rs"}));
    let request_id = RequestId::new();
    // Anthropic: 5 fresh tokens, 1.1M read from the cache.
    let effects = agent.apply(AgentCommand::BackendEvent {
        run_id,
        event: ExecutionEvent::Completed {
            request_id,
            result: ExecutionResult {
                request_id,
                usage: ModelUsage {
                    input_tokens: UsageValue::new(Some(5)),
                    cache_read_tokens: UsageValue::new(Some(1_100_000)),
                    ..ModelUsage::default()
                },
                cost: Cost::default(),
                finish_reason: "tool_use".into(),
            },
        },
    });
    complete(&mut agent, id, json!("text"), false);
    assert_eq!(
        signals(&effects),
        vec![sig("tokens_since_edit", "note", false)]
    );
}
