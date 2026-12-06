//! The supervisor's advice driven through the deterministic agent state
//! machine: when a run is reviewed, what the review request is, and what a
//! steer, a replan or a pass does to the run.

mod supervised;

use rusty_protocol::effects::AdviceRequest;
use rusty_protocol::messages::MessageRole;
use supervised::*;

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

fn advise(effects: &[AgentEffect]) -> Option<&AdviceRequest> {
    effects.iter().find_map(|effect| match effect {
        AgentEffect::Advise { request } => Some(request),
        _ => None,
    })
}

fn completed(effects: &[AgentEffect]) -> bool {
    events(effects)
        .iter()
        .any(|event| matches!(event, AgentEvent::Completed { .. }))
}

fn advised(effects: &[AgentEffect]) -> Option<(String, bool)> {
    events(effects).into_iter().find_map(|event| match event {
        AgentEvent::SupervisorAdvised {
            verdict, blocking, ..
        } => Some((verdict.clone(), *blocking)),
        _ => None,
    })
}

fn ready(
    agent: &mut Agent,
    request: &AdviceRequest,
    verdict: AdviceVerdict,
    message: &str,
) -> Vec<AgentEffect> {
    agent.apply(AgentCommand::AdviceReady {
        run_id: request.run_id,
        attempt: request.attempt,
        advice: Advice {
            verdict,
            message: message.into(),
        },
        usage: Some(rusty_protocol::usage::UsageRecord {
            model_usage: usage(90_000),
            cost: Cost::default(),
            tool_usage: None,
        }),
    })
}

trait Erased {
    fn to_json(&self) -> serde_json::Value;
}
impl<T: serde::Serialize> Erased for T {
    fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap()
    }
}

fn tail_text(request: &ExecutionRequest) -> String {
    request
        .messages
        .last()
        .unwrap()
        .content
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text } => text.clone(),
            ContentBlock::ToolResult { result, .. } => result.output_preview.clone(),
            _ => String::new(),
        })
        .collect()
}

#[test]
fn an_answer_that_is_not_done_waits_for_the_review_and_a_steer_sends_it_back() {
    let mut agent = agent(json!({ "monitor": true }));
    let (run_id, started) = start(&mut agent);
    let tools = request(&started).unwrap().tools.clone();
    call(
        &mut agent,
        run_id,
        "read_file",
        json!({"path": "src/a.rs"}),
        json!("text"),
        false,
    );

    let effects = answer(
        &mut agent,
        run_id,
        "Nothing changed yet.\n\nStatus: checkpoint — the change is large",
    );
    assert!(!completed(&effects), "the answer waits for the review");
    let review = advise(&effects).expect("a blocking review").clone();
    assert!(review.blocking);
    // The run's own request, with the question at its tail: same tools, same history.
    let json = |value: &dyn Erased| value.to_json();
    assert_eq!(json(&review.execution.tools), json(&tools));
    assert_eq!(
        json(&review.execution.messages[..agent.state.messages.len()].to_vec()),
        json(&agent.state.messages)
    );
    assert_eq!(
        review.execution.messages.last().unwrap().role,
        MessageRole::User
    );
    assert!(tail_text(&review.execution).contains("<supervisor_review signal=\"final_answer\">"));
    assert_eq!(
        review.execution.params.provider_options["rusty"]["purpose"],
        "supervisor"
    );

    let effects = ready(
        &mut agent,
        &review,
        AdviceVerdict::Steer,
        "Edit src/a.rs: split the parser first.",
    );
    assert_eq!(advised(&effects), Some(("steer".into(), true)));
    let next = request(&effects).expect("the run goes on");
    assert!(tail_text(next).contains("The supervisor reviewed the run: Edit src/a.rs"));
    assert!(!completed(&effects));

    let effects = answer(&mut agent, run_id, "Split the parser.\n\nStatus: done");
    assert!(
        completed(&effects),
        "a done answer finishes without a review"
    );
}

#[test]
fn an_on_track_or_blocked_review_lets_the_answer_finish() {
    for verdict in [
        AdviceVerdict::OnTrack,
        AdviceVerdict::Blocked,
        AdviceVerdict::Error,
    ] {
        let mut agent = agent(json!({ "monitor": true }));
        let (run_id, _) = start(&mut agent);
        let effects = answer(&mut agent, run_id, "Status: blocked — needs the API key");
        let review = advise(&effects).unwrap().clone();
        let effects = ready(&mut agent, &review, verdict, "It needs the user's key.");
        assert!(completed(&effects), "{verdict:?}");
        assert_eq!(agent.usage.records.len(), 2, "the turn and the review");
    }
}

#[test]
fn a_dropped_plan_is_reviewed_even_when_the_answer_says_done() {
    let mut agent = agent(json!({ "monitor": true }));
    let (run_id, _) = start(&mut agent);
    let plan = json!({ "todos": [
        {"content": "a", "status": "cancelled"},
        {"content": "b", "status": "cancelled"}
    ]});
    call(&mut agent, run_id, "update_todos", plan, json!("ok"), false);
    let effects = answer(&mut agent, run_id, "Status: done");
    let review = advise(&effects).expect("reviewed");
    assert!(review.blocking);
    let effects = ready(
        &mut agent,
        &review.clone(),
        AdviceVerdict::Replan,
        "Do b alone.",
    );
    let next = request(&effects).unwrap();
    assert!(tail_text(next).contains("rewrite your todo list with update_todos"));
    assert!(tail_text(next).contains("naming the files"));
}

#[test]
fn a_background_steer_arrives_with_the_next_tool_result() {
    let mut agent = agent(json!({ "monitor": true }));
    let (run_id, _) = start(&mut agent);
    let mut review = None;
    for i in 0..4 {
        let (_, effects) = call(
            &mut agent,
            run_id,
            "read_file",
            json!({"path": format!("missing{i}.rs")}),
            json!({"error": "not found"}),
            true,
        );
        review = review.or(advise(&effects).cloned());
    }
    let review = review.expect("four errors in a row ask for a review");
    assert!(!review.blocking);
    // The tool result is the tail; the question is added to it.
    assert!(tail_text(&review.execution).contains("supervisor_review signal=\"error_streak\""));

    let effects = ready(
        &mut agent,
        &review,
        AdviceVerdict::Steer,
        "Search for the file instead of guessing paths.",
    );
    assert_eq!(advised(&effects), Some(("steer".into(), false)));
    let (id, _) = call(
        &mut agent,
        run_id,
        "read_file",
        json!({"path": "src/lib.rs"}),
        json!("text"),
        false,
    );
    let text = result_text(&agent.state.messages, id);
    assert!(
        text.contains("[supervisor] The supervisor reviewed the run: Search for the file"),
        "{text}"
    );
}

#[test]
fn stale_advice_and_advice_after_the_run_are_ignored() {
    let mut agent = agent(json!({ "monitor": true }));
    let (run_id, _) = start(&mut agent);
    let effects = answer(&mut agent, run_id, "Status: checkpoint");
    let review = advise(&effects).unwrap().clone();
    let stale = AdviceRequest {
        attempt: review.attempt + 7,
        ..review.clone()
    };
    let effects = ready(&mut agent, &stale, AdviceVerdict::Steer, "ignored");
    assert!(advised(&effects).is_none() && request(&effects).is_none());
}

#[test]
fn answers_are_sent_back_at_most_twice_per_run() {
    let mut agent = agent(json!({ "monitor": true }));
    let (run_id, _) = start(&mut agent);
    for _ in 0..2 {
        let effects = answer(&mut agent, run_id, "Status: checkpoint");
        let review = advise(&effects).unwrap().clone();
        ready(&mut agent, &review, AdviceVerdict::Steer, "Keep going.");
    }
    let effects = answer(&mut agent, run_id, "Status: checkpoint");
    assert!(advise(&effects).is_none());
    assert!(completed(&effects), "the third answer stands");
}

fn auto_mode(agent: &mut Agent) {
    agent.apply(AgentCommand::ConfigureExecution {
        params: rusty_protocol::backend::ExecutionParams {
            provider_options: json!({ "rusty": { "auto_mode": true } }),
            ..Default::default()
        },
    });
}

#[test]
fn in_auto_mode_the_supervisor_decides_what_the_user_would_and_the_run_goes_on() {
    let mut agent = agent(json!({ "monitor": true }));
    auto_mode(&mut agent);
    let (run_id, _) = start(&mut agent);
    let effects = answer(
        &mut agent,
        run_id,
        "Status: blocked — should the cache key include the model?",
    );
    let review = advise(&effects).expect("reviewed").clone();
    let question = tail_text(&review.execution);
    assert!(question.contains(r#""decide""#), "{question}");
    assert!(question.contains("credentials, keys or access, payment or money"));
    assert_eq!(
        review.execution.params.provider_options["rusty"],
        json!({ "auto_mode": true, "purpose": "supervisor" })
    );

    let effects = ready(
        &mut agent,
        &review,
        AdviceVerdict::Decide,
        "Include the model: a key without it serves one model's answer to another.",
    );
    assert_eq!(advised(&effects), Some(("decide".into(), true)));
    assert!(!completed(&effects));
    let next = request(&effects).expect("the run goes on");
    let told = tail_text(next);
    assert!(told.contains("the supervisor decided for them: Include the model"));
    assert!(told.contains("Decided in Auto mode"));
}

#[test]
fn in_auto_mode_a_real_blocker_still_stops_the_run() {
    let mut agent = agent(json!({ "monitor": true }));
    auto_mode(&mut agent);
    let (run_id, _) = start(&mut agent);
    let effects = answer(&mut agent, run_id, "Status: blocked — needs the API key");
    let review = advise(&effects).unwrap().clone();
    let effects = ready(
        &mut agent,
        &review,
        AdviceVerdict::Blocked,
        "It needs the user's key.",
    );
    assert!(completed(&effects));
}

#[test]
fn without_auto_mode_decide_is_not_offered_and_does_not_send_the_answer_back() {
    let mut agent = agent(json!({ "monitor": true }));
    let (run_id, _) = start(&mut agent);
    let effects = answer(&mut agent, run_id, "Status: blocked — which name?");
    let review = advise(&effects).unwrap().clone();
    assert!(!tail_text(&review.execution).contains(r#""decide""#));
    let effects = ready(
        &mut agent,
        &review,
        AdviceVerdict::Decide,
        "Call it cache_key.",
    );
    assert!(completed(&effects), "the user decides, as before");
}
