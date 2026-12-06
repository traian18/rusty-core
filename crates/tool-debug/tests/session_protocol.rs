//! The session against a scripted adapter (tests/fixtures/fake_adapter.py):
//! the requests a native debugger gets for binaries, without depending on
//! the lldb installed here.

use std::path::PathBuf;

use rusty_tool_api::CancellationToken;
use rusty_tool_debug::adapter::{AdapterKind, LaunchSpec, Located};
use rusty_tool_debug::session::state::RunState;
use rusty_tool_debug::session::{DebugSession, NamedPoint, Resume, Start, StartPlan};

fn fake() -> Option<Located> {
    let python = rusty_tool_debug::adapter::find_on_path("python3")?;
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_adapter.py");
    Some(Located {
        kind: AdapterKind::Lldb,
        command: python,
        args: vec![script.display().to_string()],
        python: None,
    })
}

fn plan(functions: &[&str]) -> StartPlan {
    StartPlan {
        start: Start::Launch(LaunchSpec {
            program: "/w/prog".into(),
            cwd: std::env::temp_dir(),
            ..Default::default()
        }),
        adapter: AdapterKind::Lldb,
        cwd: std::env::temp_dir(),
        source_points: Vec::new(),
        function_points: functions
            .iter()
            .map(|f| NamedPoint {
                target: f.to_string(),
                condition: None,
            })
            .collect(),
    }
}

#[tokio::test]
async fn a_function_breakpoint_stops_and_the_binary_can_be_read() {
    let Some(located) = fake() else {
        eprintln!("skipped: no python3");
        return;
    };
    let (mut session, points) = DebugSession::start_with(located, plan(&["add"]))
        .await
        .unwrap();
    assert_eq!(points.len(), 1);
    assert!(points[0].verified && points[0].at == "function add");
    let state = session.state.clone();
    assert!(
        state
            .wait_until(std::time::Duration::from_secs(5), RunState::is_stopped)
            .await
    );

    let frames = session.stack(5).await.unwrap();
    assert_eq!(frames[0].location, "prog");
    assert_eq!(frames[0].instruction.as_deref(), Some("0x1000"));
    assert_eq!(frames[1].location, "/w/prog.c:9");

    let code = session.disassemble(None, -2, 4).await.unwrap();
    let lines: Vec<&str> = code["instructions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(
        lines,
        [
            "0xff8  nop  ; add",
            "0xffc  nop  ; add",
            "0x1000  nop  ; add",
            "0x1004  nop  ; add"
        ]
    );

    let memory = session.read_memory("0x2000", 0, 16).await.unwrap();
    assert!(memory["dump"][0].as_str().unwrap().contains("hello-rusty"));

    let variables = session.variables(0, None).await.unwrap().to_string();
    assert!(
        variables.contains("\"a\"") && variables.contains("pass reference to expand"),
        "{variables}"
    );
    assert_eq!(session.evaluate("a+b", 1).await.unwrap()["result"], "42");

    session.breakpoints.add_instruction(NamedPoint {
        target: "0x1004".into(),
        condition: None,
    });
    assert!(session.sync_instructions().await.unwrap()[0].verified);

    session.resume(Resume::Continue).await.unwrap();
    assert!(
        state
            .wait_until(std::time::Duration::from_secs(5), RunState::is_over)
            .await
    );
    assert_eq!(state.run_state(), RunState::Exited { exit_code: Some(0) });
    assert_eq!(state.take_output(10, None).lines[0].text, "hello-rusty 6");
    session.stop().await;
}

#[tokio::test]
async fn nothing_can_be_inspected_while_it_runs() {
    let Some(located) = fake() else { return };
    let (mut session, _) = DebugSession::start_with(located, plan(&[])).await.unwrap();
    let error = session.stack(5).await.unwrap_err();
    assert!(error.contains("not stopped"), "{error}");
    let _ = CancellationToken::new();
    session.stop().await;
}
