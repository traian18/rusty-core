//! The tracing tools against a scripted frida-trace
//! (tests/fixtures/fake_frida_trace.py): the command line, reading calls,
//! the end of the program, and the lock the debugger shares.

use std::path::PathBuf;

use rusty_tool_api::{CancellationToken, LiveTarget, ToolExecutor, ToolInput, ToolResult};
use rusty_tool_trace::{trace_tools, TraceStartTool, TraceTool};
use serde_json::{json, Value};

fn fake() -> Option<PathBuf> {
    python3_on_path()?;
    let script =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_frida_trace.py");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).ok()?;
    Some(script)
}

fn python3_on_path() -> Option<()> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .any(|d| d.join("python3").is_file())
        .then_some(())
}

fn tools(dir: &std::path::Path, live: LiveTarget, frida: PathBuf) -> (TraceStartTool, TraceTool) {
    let (start, trace) = trace_tools(dir, live);
    (start.with_frida(frida), trace)
}

async fn call(tool: &dyn ToolExecutor, arguments: Value) -> ToolResult {
    tool.execute(ToolInput { arguments }, CancellationToken::new())
        .await
        .unwrap()
}

async fn ok(tool: &dyn ToolExecutor, arguments: Value) -> Value {
    let result = call(tool, arguments.clone()).await;
    assert!(
        !result.is_error,
        "{arguments} was refused: {}",
        result.output
    );
    result.output
}

// The fake reads FAKE_FRIDA from its environment, which `env` sets per call.
#[tokio::test(flavor = "multi_thread")]
async fn a_spawned_program_is_traced_to_its_end() {
    let Some(frida) = fake() else {
        eprintln!("skipped: no python3");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("server"), "").unwrap();
    let live = LiveTarget::new();
    let (start, trace) = tools(dir.path(), live.clone(), frida);
    let answer = ok(
        &start,
        json!({
            "program": "server", "args": ["--port", "8080"], "functions": ["open"],
            "env": {"TRACE_MARK": "m1"}, "wait_seconds": 20
        }),
    )
    .await;
    assert_eq!(answer["state"]["status"], "ended", "{answer}");
    assert_eq!(answer["state"]["reason"], "Process terminated");
    assert_eq!(answer["calls"], 7, "{answer}");
    assert_eq!(answer["handlers"], 1);
    assert_eq!(answer["started"], "Started tracing 1 functions");
    let lines = answer["output"]["lines"].to_string();
    assert!(
        lines.contains("['--port', '8080']") && lines.contains("'m1'"),
        "{lines}"
    );
    assert!(
        lines.contains("/* TID 0x103 */") && lines.contains("| open_nocancel()"),
        "{lines}"
    );
    assert!(!lines.contains("Tip:"));
    assert_eq!(live.holder(), None, "an ended trace frees the target");
    ok(&trace, json!({"op": "stop"})).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_trace_holds_the_target_until_stopped() {
    let Some(frida) = fake() else { return };
    let dir = tempfile::tempdir().unwrap();
    let live = LiveTarget::new();
    let (start, trace) = tools(dir.path(), live.clone(), frida.clone());
    let answer = ok(&start, json!({
        "mode": "attach", "pid": 4242, "functions": ["recv"], "env": {"FAKE_FRIDA": "hang"}, "wait_seconds": 1
    }))
    .await;
    assert_eq!(answer["state"]["status"], "tracing", "{answer}");
    assert_eq!(answer["target"], "process 4242");
    assert_eq!(live.holder().as_deref(), Some("tracing process 4242"));

    // Another tracer sharing the lock waits its turn.
    let (other, _) = tools(dir.path(), live.clone(), frida);
    let refused = call(
        &other,
        json!({"mode": "attach", "pid": 1, "functions": ["x"]}),
    )
    .await;
    assert!(
        refused.is_error
            && refused.output["reason"]
                .as_str()
                .unwrap()
                .contains("tracing process 4242")
    );

    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    let output = ok(
        &trace,
        json!({"op": "output", "filter": "recv", "limit": 5}),
    )
    .await;
    assert_eq!(output["output"]["lines"].as_array().unwrap().len(), 5);
    let stopped = ok(&trace, json!({"op": "stop"})).await;
    assert_eq!(stopped["state"]["status"], "ended");
    assert_eq!(live.holder(), None);
    assert!(call(&trace, json!({"op": "status"})).await.is_error);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_spawn_and_a_trace_of_nothing_are_explained() {
    let Some(frida) = fake() else { return };
    let dir = tempfile::tempdir().unwrap();
    let (start, _) = tools(dir.path(), LiveTarget::new(), frida);
    let nothing = call(&start, json!({"mode": "attach", "pid": 1})).await;
    assert!(
        nothing.is_error
            && nothing.output["reason"]
                .as_str()
                .unwrap()
                .contains("name what to trace")
    );
    let missing = call(&start, json!({"program": "./nope", "functions": ["open"]})).await;
    assert!(
        missing.is_error
            && missing.output["reason"]
                .as_str()
                .unwrap()
                .contains("not found")
    );

    std::fs::write(dir.path().join("app"), "").unwrap();
    let failed = ok(&start, json!({"program": "app", "functions": ["open"], "env": {"FAKE_FRIDA": "fail"}, "wait_seconds": 10})).await;
    assert_eq!(failed["state"]["status"], "ended", "{failed}");
    assert!(
        failed["state"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("Failed to spawn"),
        "{failed}"
    );
    assert!(failed["next"].as_str().unwrap().contains("No calls"));
}
