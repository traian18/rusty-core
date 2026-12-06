//! The tools against real debug adapters. Each test returns early, saying
//! so, when its adapter (or compiler) is not installed here.

use std::path::Path;
use std::process::Command;

use rusty_tool_api::{CancellationToken, ToolExecutor, ToolInput, ToolResult};
use rusty_tool_debug::{adapter, debug_tools, DebugStartTool, DebugTool};
use serde_json::{json, Value};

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

fn lines(answer: &Value) -> String {
    answer["output"]["lines"]
        .as_array()
        .map(|l| {
            l.iter()
                .map(|v| v.as_str().unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

async fn has_debugpy(dir: &Path) -> bool {
    match adapter::locate(adapter::AdapterKind::Debugpy, dir).await {
        Ok(_) => true,
        Err(reason) => {
            eprintln!("skipped: {reason}");
            false
        }
    }
}

async fn has_lldb(dir: &Path) -> bool {
    let found = adapter::locate(adapter::AdapterKind::Lldb, dir).await;
    let cc = Command::new("cc")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if found.is_err() || !cc {
        eprintln!("skipped: lldb-dap or cc missing");
    }
    found.is_ok() && cc
}

const PYTHON: &str = "def total(items):\n    s = 0\n    for i in items:\n        s += i\n    return s\n\nprint(\"result\", total([1, 2, 3]))\n";

fn tools(dir: &Path) -> (DebugStartTool, DebugTool) {
    debug_tools(dir.to_path_buf())
}

#[tokio::test(flavor = "multi_thread")]
async fn python_logpoints_print_each_pass_without_stopping() {
    let dir = tempfile::tempdir().unwrap();
    if !has_debugpy(dir.path()).await {
        return;
    }
    std::fs::write(dir.path().join("sum.py"), PYTHON).unwrap();
    let (start, _debug) = tools(dir.path());
    let answer = ok(
        &start,
        json!({
            "program": "sum.py",
            "logpoints": [{"file": "sum.py", "line": 4, "message": "i={i} s={s}"}],
            "wait_seconds": 60
        }),
    )
    .await;
    assert_eq!(answer["state"]["status"], "exited", "{answer}");
    let output = lines(&answer);
    assert!(
        output.contains("i=1 s=0") && output.contains("i=3 s=3"),
        "{output}"
    );
    assert!(output.contains("result 6"), "{output}");
    assert_eq!(answer["points"][0]["verified"], true, "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn python_breakpoints_stop_and_show_the_frame() {
    let dir = tempfile::tempdir().unwrap();
    if !has_debugpy(dir.path()).await {
        return;
    }
    std::fs::write(dir.path().join("sum.py"), PYTHON).unwrap();
    let (start, debug) = tools(dir.path());
    let answer = ok(
        &start,
        json!({
            "program": "sum.py", "breakpoints": [{"file": "sum.py", "line": 5}], "wait_seconds": 60
        }),
    )
    .await;
    assert_eq!(answer["state"]["status"], "stopped", "{answer}");
    assert_eq!(answer["frames"][0]["name"], "total", "{answer}");
    assert!(answer["frames"][0]["location"]
        .as_str()
        .unwrap()
        .ends_with("sum.py:5"));

    let value = ok(&debug, json!({"op": "evaluate", "expression": "s * 10"})).await;
    assert_eq!(value["result"], "60");
    let variables = ok(&debug, json!({"op": "variables"})).await.to_string();
    assert!(variables.contains("\"items\""), "{variables}");

    let refused = call(&start, json!({"program": "sum.py"})).await;
    assert!(
        refused.is_error
            && refused.output["reason"]
                .as_str()
                .unwrap()
                .contains("stop it first")
    );

    let end = ok(&debug, json!({"op": "continue", "wait_seconds": 30})).await;
    assert_eq!(end["state"]["status"], "exited", "{end}");
    assert!(lines(&end).contains("result 6"));
    ok(&debug, json!({"op": "stop"})).await;
    let gone = call(&debug, json!({"op": "status"})).await;
    assert!(gone.is_error);
}

const C: &str = r#"#include <stdio.h>
static const char *greeting = "hello-rusty";
int add(int a, int b) {
    int sum = a + b;
    return sum;
}
int main(void) {
    int total = 0;
    for (int i = 1; i <= 3; i++) {
        total = add(total, i);
    }
    printf("%s %d\n", greeting, total);
    return 0;
}
"#;

fn compile(dir: &Path) -> bool {
    std::fs::write(dir.join("prog.c"), C).unwrap();
    Command::new("cc")
        .args(["-g", "-O0", "-o", "prog", "prog.c"])
        .current_dir(dir)
        .status()
        .is_ok_and(|s| s.success())
}

#[tokio::test(flavor = "multi_thread")]
async fn lldb_logpoints_and_function_breakpoints_work_on_native_code() {
    let dir = tempfile::tempdir().unwrap();
    if !has_lldb(dir.path()).await || !compile(dir.path()) {
        return;
    }
    let (start, debug) = tools(dir.path());
    let arguments = json!({
        "program": "prog",
        "logpoints": [{"file": "prog.c", "line": 5, "message": "sum={sum}"}],
        "function_breakpoints": ["add"],
        "wait_seconds": 60
    });
    let started = call(&start, arguments.clone()).await;
    let reason = started.output["reason"].as_str().unwrap_or_default();
    if started.is_error && reason.contains("crashed while loading") {
        // An lldb older than the OS crashes on every binary; nothing to test here.
        eprintln!("skipped: {reason}");
        return;
    }
    assert!(
        !started.is_error,
        "{arguments} was refused: {}",
        started.output
    );
    let answer = started.output;
    assert_eq!(answer["state"]["status"], "stopped", "{answer}");
    assert_eq!(
        answer["frames"][0]["name"]
            .as_str()
            .unwrap()
            .split('(')
            .next()
            .unwrap()
            .trim(),
        "add",
        "{answer}"
    );
    let a = ok(&debug, json!({"op": "evaluate", "expression": "a + b"})).await;
    assert_eq!(a["result"], "1", "{a}");

    // A binary's view: instructions where it stopped, and memory behind a pointer.
    let code = ok(&debug, json!({"op": "disassemble", "count": 5})).await;
    assert_eq!(code["instructions"].as_array().unwrap().len(), 5, "{code}");
    let pointer = ok(
        &debug,
        json!({"op": "evaluate", "expression": "(unsigned long)greeting", "frame": 1}),
    )
    .await;
    let address = format!(
        "0x{:x}",
        pointer["result"].as_str().unwrap().parse::<u64>().unwrap()
    );
    let memory = ok(
        &debug,
        json!({"op": "memory", "address": address, "count": 16}),
    )
    .await;
    assert!(
        memory["dump"][0].as_str().unwrap().contains("hello-rusty"),
        "{memory}"
    );

    ok(&debug, json!({"op": "clear", "target": "functions"})).await;
    let end = ok(&debug, json!({"op": "continue", "wait_seconds": 30})).await;
    assert_eq!(end["state"]["status"], "exited", "{end}");
    let output = lines(&end);
    assert!(
        output.contains("sum=1") && output.contains("sum=6"),
        "{output}"
    );
    assert!(output.contains("hello-rusty 6"), "{output}");
}
