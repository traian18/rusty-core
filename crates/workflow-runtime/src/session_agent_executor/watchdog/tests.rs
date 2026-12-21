use super::*;

fn edit(path: &str) -> Value {
    json!({ "path": path, "old_string": "a", "new_string": "b" })
}

#[test]
fn healthy_attempt_is_left_alone() {
    // The busiest accepted build of the traces: 44 edits of one file.
    let dog = Watchdog::new(Limits::default());
    let verdicts: Vec<_> = (0..44)
        .map(|_| dog.observe("edit_file", &edit("src/a.ts"), false, &json!("ok")))
        .collect();
    let nudges: Vec<_> = verdicts
        .iter()
        .enumerate()
        .filter(|(_, v)| **v != Verdict::Fine)
        .collect();
    assert_eq!(nudges.len(), 1);
    assert_eq!(nudges[0].0, 24);
    assert!(dog.stopped().is_none());
}

#[test]
fn failed_edits_nudge_once_then_stop() {
    let dog = Watchdog::new(Limits::default());
    let mut nudges = 0;
    let mut stopped = None;
    for _ in 0..12 {
        match dog.observe(
            "edit_file",
            &edit("src/a.ts"),
            true,
            &json!({"error":"old_string was not found"}),
        ) {
            Verdict::Nudge(_) => nudges += 1,
            Verdict::Stop(reason) => stopped = Some(reason),
            Verdict::Fine => {}
        }
    }
    assert_eq!(nudges, 1);
    assert!(stopped.unwrap().contains("failed_edits reached 12"));
}

#[test]
fn rereading_one_file_stops_the_attempt() {
    let dog = Watchdog::new(Limits::default());
    let args = json!({ "path": "./src/useAgentTab.ts", "start_line": 1, "end_line": 20 });
    let verdicts: Vec<_> = (0..25)
        .map(|_| dog.observe("read_file", &args, false, &json!("text")))
        .collect();
    assert!(matches!(verdicts[11], Verdict::Nudge(_)));
    assert!(matches!(verdicts[24], Verdict::Stop(ref r) if r.contains("reads:src/useAgentTab.ts")));
}

#[test]
fn checks_that_get_better_are_progress() {
    let dog = Watchdog::new(Limits::default());
    for errors in [29, 28, 16, 14, 12, 11, 2] {
        let out = json!(format!("typecheck: FAILED\n  {errors} errors:\n  - a.ts:1"));
        assert_eq!(
            dog.observe("run_check", &json!({}), true, &out),
            Verdict::Fine
        );
    }
}

#[test]
fn each_check_is_compared_with_itself() {
    // The T4 run of 2026-10-25: a focused test with 1 failure, then a
    // typecheck going 12, 12, 8, 4, 2 was wrongly stopped as stuck.
    let dog = Watchdog::new(Limits::default());
    let test =
        json!({"check":"test","path":"rusty-ide","test_file":"src/AgentTab.multiChat.test.tsx"});
    let typecheck = json!({"check":"typecheck","path":"rusty-ide"});
    let out = |n: u32| json!({ "error": format!("FAILED (exit 2)\n  {n} errors:\n  - a.ts:1") });
    assert_eq!(
        dog.observe(
            "run_check",
            &test,
            true,
            &json!({"error":"Result: 1 failed (1)\n  1 error:"})
        ),
        Verdict::Fine
    );
    for errors in [12, 12, 8, 4, 2] {
        assert_eq!(
            dog.observe("run_check", &typecheck, true, &out(errors)),
            Verdict::Fine,
            "{errors}"
        );
    }
    // The same test failing the same way again and again is still stuck.
    let stuck: Vec<_> = (0..7)
        .map(|_| dog.observe("run_check", &test, true, &out(1)))
        .collect();
    assert!(matches!(stuck[2], Verdict::Nudge(_)));
    assert!(matches!(stuck[5], Verdict::Stop(_)));
}

#[test]
fn apply_changes_is_judged_by_its_check_like_run_check() {
    let changes =
        json!({ "edits": [{ "path": "src/a.ts", "old_string": "a", "new_string": "b" }] });
    let hints = |errors: u32| {
        (
            json!({ "error": format!("CHECK typecheck (ide): FAILED\n  {errors} errors:\n  - a.ts:1") }),
            vec![
                ToolHint::FilesChanged {
                    paths: vec!["src/a.ts".into()],
                },
                ToolHint::CheckRan {
                    check: "typecheck".into(),
                    passed: false,
                    narrowed: false,
                },
            ],
        )
    };
    // Fixing its errors call by call is progress, though every call failed.
    let fixing = Watchdog::new(Limits::default());
    for errors in [29, 28, 16, 14, 12, 11, 2, 1] {
        let (out, reported) = hints(errors);
        assert_eq!(
            fixing.observe_reported("apply_changes", &changes, true, &out, &reported),
            Verdict::Fine,
            "{errors}"
        );
    }
    // Stuck at the same errors, it is stopped as a stuck run_check would be.
    let stuck = Watchdog::new(Limits::default());
    let verdicts: Vec<_> = (0..7)
        .map(|_| {
            let (out, reported) = hints(29);
            stuck.observe_reported("apply_changes", &changes, true, &out, &reported)
        })
        .collect();
    assert!(matches!(verdicts[3], Verdict::Nudge(_)));
    assert!(matches!(verdicts[6], Verdict::Stop(_)));
}

#[test]
fn checks_stuck_at_the_same_errors_stop() {
    let dog = Watchdog::new(Limits::default());
    let out = json!("typecheck: FAILED\n  29 errors:");
    let verdicts: Vec<_> = (0..7)
        .map(|_| dog.observe("run_check", &json!({}), true, &out))
        .collect();
    assert!(matches!(verdicts[3], Verdict::Nudge(_)));
    assert!(matches!(verdicts[6], Verdict::Stop(_)));
    // A passing check would have started over.
    let fresh = Watchdog::new(Limits::default());
    for _ in 0..5 {
        fresh.observe("run_check", &json!({}), true, &out);
    }
    fresh.observe("run_check", &json!({}), false, &json!("passed"));
    assert_eq!(
        fresh.observe("run_check", &json!({}), true, &out),
        Verdict::Fine
    );
}

#[test]
fn after_a_stop_tools_are_refused_then_the_run_is_cancelled() {
    let dog = Watchdog::new(Limits {
        failed_edits: Threshold { nudge: 1, stop: 2 },
        ..Limits::default()
    });
    dog.observe("edit_file", &edit("a"), true, &json!("x"));
    assert!(matches!(
        dog.observe("edit_file", &edit("a"), true, &json!("x")),
        Verdict::Stop(_)
    ));
    for _ in 0..3 {
        assert!(dog.refuse().unwrap().contains("Do not call more tools"));
        assert!(!dog.hard_stop().is_cancelled());
    }
    dog.refuse();
    assert!(dog.hard_stop().is_cancelled());
}

#[test]
fn running_out_of_time_stops_at_the_next_call() {
    let dog = Watchdog::new(Limits {
        duration: Duration::ZERO,
        ..Limits::default()
    });
    assert!(dog.refuse().is_some());
    assert!(dog.stopped().unwrap().contains("minutes"));
}

#[test]
fn error_counts_are_read_from_check_output() {
    assert_eq!(
        error_count("FAILED (exit 2) in 6.9s\n  29 errors:\n  - x"),
        Some(29)
    );
    assert_eq!(error_count("found 1 error."), Some(1));
    assert_eq!(error_count("tests failed"), None);
}

#[test]
fn error_counts_are_read_from_a_failure_object() {
    let failure = json!({"error": "typecheck for rusty-ide: FAILED\n\n[1/2] npm run typecheck: FAILED (exit 2)\n  12 errors:\n  - a.ts:1"});
    assert_eq!(error_count(&output_text(&failure)), Some(12));
}

#[test]
fn notes_are_added_to_every_kind_of_result() {
    assert_eq!(with_note(json!("a"), "n"), json!("a\n\n[workflow] n"));
    assert_eq!(
        with_note(json!({"x":1}), "n"),
        json!({"x":1,"workflow_note":"n"})
    );
    assert_eq!(
        with_note(json!([1]), "n"),
        json!({"result":[1],"workflow_note":"n"})
    );
}

#[test]
fn a_planner_is_nudged_to_write_its_plan_and_never_stopped() {
    let dog = Watchdog::new(Limits::planner());
    let read = json!({ "path": "src/a.ts" });
    let verdicts: Vec<_> = (0..120)
        .map(|_| dog.observe("read_file", &read, false, &json!("text")))
        .collect();
    let notes: Vec<_> = verdicts
        .iter()
        .filter_map(|verdict| match verdict {
            Verdict::Nudge(note) => Some(note.clone()),
            Verdict::Stop(reason) => panic!("a planner was stopped: {reason}"),
            Verdict::Fine => None,
        })
        .collect();
    assert_eq!(notes.len(), 2);
    assert!(notes[0].contains("read src/a.ts 4 times"), "{}", notes[0]);
    assert!(notes[1].contains("write the plan now"), "{}", notes[1]);
    assert!(dog.stopped().is_none());
    assert!(dog.refuse().is_none());
}

#[test]
fn time_spent_waiting_does_not_count_as_working() {
    let dog = Watchdog::new(Limits {
        duration: Duration::from_millis(40),
        ..Limits::default()
    });
    std::thread::sleep(Duration::from_millis(60));
    dog.note_wait(Duration::from_secs(1));
    assert!(
        dog.refuse().is_none(),
        "the attempt waited, it did not work"
    );
    let dog = Watchdog::new(Limits {
        duration: Duration::from_millis(40),
        ..Limits::default()
    });
    std::thread::sleep(Duration::from_millis(60));
    assert!(dog.refuse().is_some());
}

#[tokio::test]
async fn a_wait_s_checks_are_not_counted_and_its_time_reaches_the_watchdog() {
    use rusty_runtime::testing::{FakeToolExecutor, FakeToolRegistry};
    use rusty_tool_api::{ToolDescriptor, ToolId, ToolInput};

    let dog = Watchdog::new(Limits {
        tool_calls: Threshold { nudge: 1, stop: 2 },
        duration: Duration::from_millis(40),
        ..Limits::default()
    });
    let mut inner = FakeToolRegistry::new();
    inner.add_executor(Arc::new(FakeToolExecutor::new(ToolDescriptor {
        id: ToolId::new("run_command"),
        name: "run_command".into(),
        description: String::new(),
        input_schema: json!({}),
    })));
    let registry = WatchedRegistry {
        inner: Arc::new(inner),
        watchdog: dog.clone(),
    };
    let command = registry.get_executor("run_command").unwrap();
    for _ in 0..5 {
        let result = command
            .execute(
                ToolInput {
                    arguments: json!({ "program": "gh", "approval_key": "agent_wait:call-1" }),
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(result.output.get("workflow_note").is_none());
    }
    assert!(
        dog.stopped().is_none(),
        "five checks are not five tool calls"
    );

    std::thread::sleep(Duration::from_millis(60));
    registry.note_wait(Duration::from_secs(1));
    assert!(dog.refuse().is_none());
}
