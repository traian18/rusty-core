use serde_json::{json, Value};

use super::*;

fn edit(path: &str) -> Value {
    json!({ "path": path, "old_string": "a", "new_string": "b" })
}

fn todos(statuses: &[&str]) -> Value {
    json!({ "todos": statuses.iter().enumerate().map(|(i, s)| json!({"content": format!("step {i}"), "status": s})).collect::<Vec<_>>() })
}

fn kinds(signals: &[Signal]) -> Vec<(SignalKind, Level)> {
    signals.iter().map(|s| (s.kind, s.level)).collect()
}

#[test]
fn a_healthy_build_gets_one_note_and_no_advice() {
    // The busiest accepted build of the 2026-10-25 traces: 44 edits of one file.
    let limits = Limits::run();
    let mut state = MonitorState::default();
    let mut all = Vec::new();
    for i in 0..44 {
        let change =
            json!({ "path": "src/a.ts", "old_string": format!("a{i}"), "new_string": "b" });
        all.extend(state.on_request(&limits, 20_000));
        all.extend(state.on_tool_result(&limits, "edit_file", &change, false, "ok"));
    }
    assert_eq!(kinds(&all), vec![(SignalKind::EditsOfOneFile, Level::Note)]);
}

#[test]
fn counters_note_then_ask_for_advice_once_each() {
    let limits = Limits::run();
    let mut state = MonitorState::default();
    let mut all = Vec::new();
    for _ in 0..12 {
        all.extend(state.on_tool_result(
            &limits,
            "edit_file",
            &edit("src/a.ts"),
            true,
            "old_string was not found",
        ));
    }
    let failed: Vec<_> = all
        .iter()
        .filter(|s| s.kind == SignalKind::FailedEdits)
        .map(|s| (s.value, s.level))
        .collect();
    assert_eq!(failed, vec![(6, Level::Note), (12, Level::Advise)]);
    // Four failures in a row also asked for advice, once.
    let streak: Vec<_> = all
        .iter()
        .filter(|s| s.kind == SignalKind::ErrorStreak)
        .collect();
    assert_eq!(streak.len(), 1);
    assert_eq!(streak[0].value, 4);
    assert_eq!(streak[0].level, Level::Advise);
}

#[test]
fn identical_calls_in_a_row_ask_for_advice_but_bookkeeping_does_not() {
    let limits = Limits::run();
    let mut state = MonitorState::default();
    let grep = json!({ "pattern": "fn main" });
    let mut all = Vec::new();
    for _ in 0..3 {
        all.extend(state.on_tool_result(
            &limits,
            "update_todos",
            &todos(&["pending"]),
            false,
            "ok",
        ));
    }
    assert!(all.is_empty());
    for _ in 0..3 {
        all.extend(state.on_tool_result(&limits, "search", &grep, false, "none"));
    }
    assert_eq!(kinds(&all), vec![(SignalKind::RepeatedCall, Level::Advise)]);
    // A different call in between starts over.
    let mut fresh = MonitorState::default();
    for args in [&grep, &json!({"pattern": "x"}), &grep, &grep] {
        assert!(fresh
            .on_tool_result(&limits, "search", args, false, "none")
            .is_empty());
    }
}

#[test]
fn tokens_since_the_last_edit_note_then_advise_and_an_edit_resets_them() {
    let limits = Limits::run();
    let mut state = MonitorState::default();
    let mut all = Vec::new();
    for _ in 0..9 {
        all.extend(state.on_request(&limits, 100_000));
    }
    assert!(all.is_empty());
    all.extend(state.on_request(&limits, 100_000));
    assert_eq!(
        kinds(&all),
        vec![(SignalKind::TokensSinceEdit, Level::Note)]
    );
    state.on_tool_result(&limits, "write_file", &edit("a.rs"), false, "ok");
    // A failed edit is not progress.
    state.on_tool_result(&limits, "edit_file", &edit("a.rs"), true, "no match");
    let after: Vec<_> = (0..20)
        .flat_map(|_| state.on_request(&limits, 100_000))
        .collect();
    assert_eq!(
        kinds(&after),
        vec![(SignalKind::TokensSinceEdit, Level::Advise)]
    );
    assert_eq!(after[0].value, 2_000);
}

#[test]
fn a_combined_call_counts_its_reported_edits_and_check() {
    let limits = Limits::run();
    let mut state = MonitorState::default();
    for _ in 0..10 {
        state.on_request(&limits, 100_000);
    }
    // apply_changes: its name is neither an edit nor a check.
    let args = json!({ "edits": [{ "path": "src/a.ts" }] });
    let first = state.on_reported_tool_result(
        &limits,
        "apply_changes",
        &args,
        true,
        "2 errors",
        Some(&["./src/a.ts"]),
        Some(("typecheck", false)),
    );
    assert!(first.is_empty(), "one failure is not a repeat");
    let after: Vec<_> = (0..9)
        .flat_map(|_| state.on_request(&limits, 100_000))
        .collect();
    assert!(
        after.is_empty(),
        "its edits reset the tokens since the last edit"
    );
    let second = state.on_reported_tool_result(
        &limits,
        "apply_changes",
        &args,
        true,
        "2 errors",
        Some(&["src/a.ts"]),
        Some(("typecheck", false)),
    );
    assert!(
        second
            .iter()
            .any(|s| s.kind == SignalKind::SameCheckFailed && s.value == 2),
        "the same check failed twice: {second:?}"
    );
}

#[test]
fn a_combined_call_that_kept_its_edits_is_not_a_streak_of_failed_calls() {
    let limits = Limits::run();
    let mut state = MonitorState::default();
    let streak = |signals: &[Signal]| signals.iter().any(|s| s.kind == SignalKind::ErrorStreak);
    // Each call kept its edits and only its check failed: like edit, check, edit, check.
    for errors in [9, 7, 5, 3, 1] {
        let found = state.on_reported_tool_result(
            &limits,
            "apply_changes",
            &json!({ "edits": [{ "path": "src/a.ts" }], "n": errors }),
            true,
            &format!("{errors} errors"),
            Some(&["src/a.ts"]),
            Some(("typecheck", false)),
        );
        assert!(!streak(&found), "{errors}: {found:?}");
    }
    // A call whose edits did not apply is a failed call.
    let failed: Vec<_> = (0..4)
        .flat_map(|n| {
            state.on_reported_tool_result(
                &limits,
                "apply_changes",
                &json!({ "n": n }),
                true,
                "Nothing was written.",
                None,
                None,
            )
        })
        .collect();
    assert!(streak(&failed), "{failed:?}");
}

#[test]
fn a_check_tool_is_counted_by_its_name_not_again_by_its_report() {
    let limits = Limits::run();
    let mut state = MonitorState::default();
    let args = json!({ "check": "typecheck" });
    let mut failing = || {
        state.on_reported_tool_result(
            &limits,
            "run_check",
            &args,
            true,
            "2 errors",
            None,
            Some(("typecheck", false)),
        )
    };
    let same_check = |signals: &[Signal]| {
        signals
            .iter()
            .find(|s| s.kind == SignalKind::SameCheckFailed)
            .map(|s| s.value)
    };
    // Counted twice, the first failure would already be the second.
    assert_eq!(same_check(&failing()), None);
    assert_eq!(same_check(&failing()), Some(2));
}

#[test]
fn a_dropped_plan_is_a_decision_point_without_a_note() {
    let limits = Limits::run();
    let mut state = MonitorState::default();
    let trimmed = state.on_tool_result(
        &limits,
        "update_todos",
        &todos(&["completed", "completed", "cancelled", "pending"]),
        false,
        "ok",
    );
    assert!(trimmed.is_empty(), "one step cut after two done is a trim");
    let dropped = state.on_tool_result(
        &limits,
        "update_todos",
        &todos(&["completed", "cancelled", "cancelled", "cancelled"]),
        false,
        "ok",
    );
    assert_eq!(
        kinds(&dropped),
        vec![(SignalKind::TodosCancelled, Level::Advise)]
    );
    assert!(dropped[0].note().is_none());
    assert!(dropped[0].message.contains("cancelled 3 of its 4"));
    // The same list again is not news.
    assert!(state
        .on_tool_result(
            &limits,
            "update_todos",
            &todos(&["completed", "cancelled", "cancelled", "cancelled"]),
            false,
            "ok"
        )
        .is_empty());
}

#[test]
fn every_answer_that_is_not_done_is_reported() {
    let limits = Limits::run();
    let mut state = MonitorState::default();
    assert!(state.on_final_answer(&limits, "done").is_empty());
    assert!(state.on_final_answer(&limits, "").is_empty());
    let first = state.on_final_answer(&limits, "checkpoint");
    let second = state.on_final_answer(&limits, "not done");
    assert_eq!(
        kinds(&first),
        vec![(SignalKind::FinalNotDone, Level::Advise)]
    );
    assert_eq!(second[0].value, 2);
    assert!(second[0].note().is_none());
}

#[test]
fn an_attempt_has_no_chat_signals_or_decision_points() {
    let limits = Limits::attempt();
    let mut state = MonitorState::default();
    let mut all = Vec::new();
    for _ in 0..5 {
        all.extend(state.on_request(&limits, 1_000_000));
        all.extend(state.on_tool_result(&limits, "search", &json!({}), true, "error"));
    }
    all.extend(state.on_tool_result(
        &limits,
        "update_todos",
        &todos(&["cancelled", "cancelled"]),
        false,
        "ok",
    ));
    all.extend(state.on_final_answer(&limits, "checkpoint"));
    assert!(all.is_empty(), "{all:?}");
}

#[test]
fn a_jump_past_two_levels_gives_only_the_highest() {
    let limits = Limits::run();
    let mut state = MonitorState::default();
    let signals = state.on_request(&limits, 2_500_000);
    assert_eq!(
        kinds(&signals),
        vec![(SignalKind::TokensSinceEdit, Level::Advise)]
    );
    assert!(state.on_request(&limits, 1).is_empty());
}

#[test]
fn the_state_survives_a_round_trip() {
    let limits = Limits::run();
    let mut state = MonitorState::default();
    for _ in 0..6 {
        state.on_tool_result(&limits, "edit_file", &edit("a"), true, "x");
    }
    let restored: MonitorState =
        serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
    assert_eq!(restored, state);
    let mut restored = restored;
    // The note at 6 was given before the restore and is not given again.
    let next = restored.on_tool_result(&limits, "edit_file", &edit("a"), true, "x");
    assert!(next.iter().all(|s| s.kind != SignalKind::FailedEdits));
}

#[test]
fn previews_are_read_as_the_text_of_their_json() {
    assert_eq!(
        preview_text(r#"{"error":"FAILED\n  3 errors:"}"#),
        "FAILED\n  3 errors:"
    );
    assert_eq!(preview_text("plain"), "plain");
    assert_eq!(
        error_count(&preview_text(r#"{"error":"  3 errors:"}"#)),
        Some(3)
    );
}

#[test]
fn a_second_unfinished_build_of_a_task_asks_for_advice() {
    assert!(repeated_bad_attempt("T3", 1, "checkpoint").is_none());
    let signal = repeated_bad_attempt("T3", 2, " status checkpoint ").unwrap();
    assert_eq!(signal.kind, SignalKind::RepeatedBadAttempt);
    assert_eq!(signal.level, Level::Advise);
    assert_eq!(signal.key, "task:T3");
    assert!(signal.note().is_none());
    assert!(signal.message.ends_with("the last one: status checkpoint"));
}

#[test]
fn prompt_tokens_follow_either_provider_convention() {
    // OpenAI / Codex: cached input is part of input_tokens.
    assert_eq!(
        prompt_tokens(Some(120_000), Some(100_000), None),
        Some(120_000)
    );
    // Anthropic: cached input comes on top of input_tokens.
    assert_eq!(
        prompt_tokens(Some(3), Some(110_000), Some(2_000)),
        Some(112_003)
    );
    assert_eq!(prompt_tokens(Some(500), None, None), Some(500));
    assert_eq!(prompt_tokens(None, Some(10), None), None);
}

#[test]
fn a_plan_that_names_files_notes_an_edit_outside_them_once() {
    let limits = Limits::run();
    let mut state = MonitorState::default();
    let plan = json!({ "todos": [
        {"content": "Split parse() in src/parser.rs into parse_head and parse_body", "status": "completed"},
        {"content": "Update the callers under crates/cli/src/", "status": "in_progress"},
        {"content": "Drop the old helper in src/legacy.rs", "status": "cancelled"},
        {"content": "Run the tests, e.g. the parser suite.", "status": "pending"}
    ]});
    assert!(state
        .on_tool_result(&limits, "update_todos", &plan, false, "ok")
        .is_empty());
    for inside in ["/ws/src/parser.rs", "crates/cli/src/main.rs"] {
        assert!(
            state
                .on_tool_result(&limits, "edit_file", &edit(inside), false, "ok")
                .is_empty(),
            "{inside}"
        );
    }
    let outside = state.on_tool_result(&limits, "write_file", &edit("src/legacy.rs"), false, "ok");
    assert_eq!(
        kinds(&outside),
        vec![(SignalKind::EditOutsidePlan, Level::Note)]
    );
    assert!(outside[0]
        .note()
        .unwrap()
        .contains("src/legacy.rs, which no step of your plan names"));
    // Once per file; a failed edit changed nothing.
    let again = json!({ "path": "src/legacy.rs", "old_string": "x", "new_string": "y" });
    assert!(state
        .on_tool_result(&limits, "edit_file", &again, false, "ok")
        .is_empty());
    assert!(state
        .on_tool_result(
            &limits,
            "edit_file",
            &edit("src/other.rs"),
            true,
            "no match"
        )
        .iter()
        .all(|s| s.kind != SignalKind::EditOutsidePlan));
}

#[test]
fn a_plan_without_file_names_or_an_attempt_gives_no_plan_notes() {
    let words = json!({ "todos": [
        {"content": "Look at the input/output handling", "status": "in_progress"},
        {"content": "Fix it", "status": "pending"}
    ]});
    let named = json!({ "todos": [{"content": "Edit src/a.rs", "status": "in_progress"}] });
    for (limits, plan) in [(Limits::run(), &words), (Limits::attempt(), &named)] {
        let mut state = MonitorState::default();
        state.on_tool_result(&limits, "update_todos", plan, false, "ok");
        let signals = state.on_tool_result(&limits, "edit_file", &edit("src/b.rs"), false, "ok");
        assert!(
            signals
                .iter()
                .all(|s| s.kind != SignalKind::EditOutsidePlan),
            "{signals:?}"
        );
    }
}

#[test]
fn a_check_failing_twice_triggers_guides_without_a_note() {
    let limits = Limits::run();
    let mut state = MonitorState::default();
    let test = json!({ "command": "cargo test -p a" });
    let other = json!({ "command": "cargo check" });
    let first = state.on_tool_result(&limits, "run_check", &test, true, "1 failed");
    assert!(first.is_empty());
    // Another check passing in between does not reset this one.
    state.on_tool_result(&limits, "run_check", &other, false, "ok");
    let second = state.on_tool_result(&limits, "run_check", &test, true, "1 failed");
    assert_eq!(
        kinds(&second),
        vec![(SignalKind::SameCheckFailed, Level::Note)]
    );
    assert!(second[0].note().is_none());
    assert!(SignalKind::from_name("same_check_failed").is_some());
    // Off for planners.
    let mut planner = MonitorState::default();
    for _ in 0..3 {
        let signals = planner.on_tool_result(&Limits::planner(), "run_check", &test, true, "x");
        assert!(signals
            .iter()
            .all(|s| s.kind != SignalKind::SameCheckFailed));
    }
}

#[test]
fn an_answer_that_opens_by_saying_it_is_not_done_is_not_done() {
    use crate::lead_not_done;
    // The 2026-12-05 exxora answers, which had no status line.
    assert!(lead_not_done(
        "**B0 remains incomplete.** I extended the draft contract."
    ));
    assert!(lead_not_done(
        "**Phase 0 is not finished.** I advanced the contract."
    ));
    assert!(lead_not_done(
        "B0 is closer, but it is not complete. The draft passes."
    ));
    assert!(lead_not_done("## Phase 0 isn’t done yet\n\nMore below."));
    assert!(!lead_not_done(
        "Fixed the incomplete validation in `parser.rs`. Tests pass."
    ));
    assert!(!lead_not_done(
        "All done: the endpoint works.\n\nThe old flow is not complete anymore."
    ));
    assert!(!lead_not_done(
        "The API is complete. Earlier, B0 is not complete was the status."
    ));
}
