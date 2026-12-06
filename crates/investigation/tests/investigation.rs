//! The `investigation` tool end to end, over a temporary case folder.

use rusty_investigation::{InvestigationTool, Store};
use rusty_tool_api::{CancellationToken, ToolExecutor, ToolInput, ToolResult};
use serde_json::{json, Value};

async fn call(tool: &InvestigationTool, arguments: Value) -> ToolResult {
    tool.execute(ToolInput { arguments }, CancellationToken::new())
        .await
        .expect("the tool never fails as infrastructure")
}

async fn ok(tool: &InvestigationTool, arguments: Value) -> Value {
    let result = call(tool, arguments.clone()).await;
    assert!(
        !result.is_error,
        "{arguments} was refused: {}",
        result.output
    );
    result.output
}

async fn refused(tool: &InvestigationTool, arguments: Value) -> String {
    let result = call(tool, arguments.clone()).await;
    assert!(
        result.is_error,
        "{arguments} was accepted: {}",
        result.output
    );
    result.output["reason"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

async fn started(dir: &std::path::Path) -> (InvestigationTool, String) {
    let tool = InvestigationTool::new(dir);
    let out = ok(
        &tool,
        json!({
            "op": "start",
            "title": "Who sets the session cookie",
            "question": "Which component sets the session cookie after login?",
            "target_kind": "source",
            "target": "web app in ./app",
            "answer_criteria": "the function and the request that set it"
        }),
    )
    .await;
    let id = out["id"].as_str().unwrap().to_string();
    (tool, id)
}

#[tokio::test]
async fn a_case_is_written_where_git_does_not_keep_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_tool, id) = started(dir.path()).await;
    assert!(id.ends_with("-who-sets-the-session-cookie"), "{id}");
    assert!(dir.path().join(&id).join("case.json").is_file());
    assert!(dir.path().join(&id).join("case.md").is_file());
    let ignore = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    assert!(ignore.lines().any(|line| line == "*"));
}

#[tokio::test]
async fn ops_other_than_start_list_and_open_need_an_active_case() {
    let dir = tempfile::tempdir().unwrap();
    let tool = InvestigationTool::new(dir.path());
    let reason = refused(&tool, json!({"op": "status"})).await;
    assert!(reason.contains("No investigation is open"), "{reason}");
    ok(&tool, json!({"op": "gate"})).await;
}

#[tokio::test]
async fn a_behaviour_claim_needs_runtime_evidence_to_be_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let (tool, _) = started(dir.path()).await;
    ok(
        &tool,
        json!({"op": "hypothesis", "statement": "login() sets the cookie", "kind": "behaviour"}),
    )
    .await;

    let reason = refused(
        &tool,
        json!({"op": "hypothesis", "id": "H1", "status": "confirmed"}),
    )
    .await;
    assert!(reason.contains("no supporting evidence"), "{reason}");

    ok(
        &tool,
        json!({
            "op": "evidence", "evidence_kind": "code", "summary": "login() calls set_cookie",
            "location": "app/auth.rs:42", "hypotheses": ["H1"]
        }),
    )
    .await;
    let reason = refused(
        &tool,
        json!({"op": "hypothesis", "id": "h1", "status": "confirmed"}),
    )
    .await;
    assert!(reason.contains("runtime evidence"), "{reason}");

    ok(&tool, json!({
        "op": "evidence", "evidence_kind": "trace", "summary": "logpoint in login() fired before Set-Cookie",
        "source": "RUST_LOG=debug cargo run", "detail": "line 1\nline 2", "hypotheses": ["H1"], "by": "tracer"
    })).await;
    let out = ok(
        &tool,
        json!({"op": "hypothesis", "id": "H1", "status": "confirmed"}),
    )
    .await;
    let board = out["board"].as_str().unwrap();
    assert!(
        board.contains("H1 [confirmed] (behaviour) login() sets the cookie | for: E1,E2*"),
        "{board}"
    );
}

#[tokio::test]
async fn static_only_needs_a_reason_and_refuting_needs_contrary_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let (tool, id) = started(dir.path()).await;
    ok(
        &tool,
        json!({"op": "hypothesis", "statement": "the arm64 build checks a licence file"}),
    )
    .await;
    ok(&tool, json!({"op": "evidence", "evidence_kind": "binary", "summary": "strings show licence.key", "hypotheses": ["H1"]})).await;
    let reason = refused(
        &tool,
        json!({"op": "hypothesis", "id": "H1", "status": "confirmed", "static_only": true}),
    )
    .await;
    assert!(reason.contains("static_only"), "{reason}");
    ok(
        &tool,
        json!({"op": "hypothesis", "id": "H1", "status": "confirmed", "static_only": true,
        "note": "no arm64 machine to run it on"}),
    )
    .await;

    ok(
        &tool,
        json!({"op": "hypothesis", "statement": "the cookie is set by middleware"}),
    )
    .await;
    let reason = refused(
        &tool,
        json!({"op": "hypothesis", "id": "H2", "status": "refuted"}),
    )
    .await;
    assert!(reason.contains("no refuting evidence"), "{reason}");
    ok(&tool, json!({"op": "evidence", "evidence_kind": "debugger", "summary": "no middleware frame on the stack",
        "hypotheses": ["H2"], "stance": "refutes"})).await;
    ok(
        &tool,
        json!({"op": "hypothesis", "id": "H2", "status": "refuted"}),
    )
    .await;

    let saved = Store::new(dir.path()).load(&id).unwrap();
    assert!(saved.hypotheses[0].static_only);
    assert_eq!(
        saved.evidence[1].stance,
        rusty_investigation::model::Stance::Refutes
    );
}

#[tokio::test]
async fn the_gate_holds_an_open_case_and_lets_a_paused_or_concluded_one_go() {
    let dir = tempfile::tempdir().unwrap();
    let (tool, id) = started(dir.path()).await;
    let reason = refused(&tool, json!({"op": "gate"})).await;
    assert!(
        reason.contains(&id) && reason.contains("conclude"),
        "{reason}"
    );

    ok(
        &tool,
        json!({"op": "pause", "reason": "need the staging URL"}),
    )
    .await;
    ok(&tool, json!({"op": "gate"})).await;
    ok(&tool, json!({"op": "open"})).await;
    refused(&tool, json!({"op": "gate"})).await;

    ok(
        &tool,
        json!({"op": "hypothesis", "statement": "login() sets it"}),
    )
    .await;
    let reason = refused(
        &tool,
        json!({"op": "conclude", "summary": "login() sets it"}),
    )
    .await;
    assert!(
        reason.contains("No evidence") && reason.contains("H1"),
        "{reason}"
    );
    ok(&tool, json!({"op": "evidence", "evidence_kind": "observation", "summary": "cookie appears after login", "hypotheses": ["H1"]})).await;
    ok(
        &tool,
        json!({"op": "hypothesis", "id": "H1", "status": "confirmed"}),
    )
    .await;
    let out = ok(
        &tool,
        json!({"op": "conclude", "summary": "login() sets it"}),
    )
    .await;
    let warnings = out["warnings"].to_string();
    assert!(
        warnings.contains("behaviour model") && warnings.contains("refute"),
        "{warnings}"
    );
    ok(&tool, json!({"op": "gate"})).await;
    let reason = refused(&tool, json!({"op": "phase", "phase": "trace"})).await;
    assert!(reason.contains("concluded"), "{reason}");
}

#[tokio::test]
async fn a_new_session_finds_and_reopens_a_case() {
    let dir = tempfile::tempdir().unwrap();
    let (first, id) = started(dir.path()).await;
    ok(
        &first,
        json!({"op": "model", "section": "Login flow", "body": "```mermaid\nsequenceDiagram\n```"}),
    )
    .await;

    let second = InvestigationTool::new(dir.path());
    let list = ok(&second, json!({"op": "list"})).await;
    assert_eq!(list["investigations"][0]["id"], json!(id));
    let reason = refused(&second, json!({"op": "open", "id": "../escape"})).await;
    assert!(reason.contains("not an investigation id"), "{reason}");
    let out = ok(&second, json!({"op": "open", "id": id})).await;
    assert!(out["board"]
        .as_str()
        .unwrap()
        .contains("Model sections: Login flow"));
    let md = std::fs::read_to_string(dir.path().join(&id).join("case.md")).unwrap();
    assert!(md.contains("### Login flow"), "{md}");
}

#[tokio::test]
async fn evidence_details_go_to_a_file_and_links_must_exist() {
    let dir = tempfile::tempdir().unwrap();
    let (tool, id) = started(dir.path()).await;
    let reason = refused(
        &tool,
        json!({"op": "evidence", "evidence_kind": "trace", "summary": "x", "hypotheses": ["H9"]}),
    )
    .await;
    assert!(reason.contains("H9"), "{reason}");
    ok(&tool, json!({"op": "evidence", "evidence_kind": "capture", "summary": "POST /login", "detail": "HTTP/1.1 200"})).await;
    let saved = Store::new(dir.path()).load(&id).unwrap();
    assert_eq!(
        saved.evidence[0].detail_file.as_deref(),
        Some("evidence/E1.txt")
    );
    assert_eq!(
        saved.evidence[0].stance,
        rusty_investigation::model::Stance::Context
    );
    let detail = std::fs::read_to_string(dir.path().join(&id).join("evidence/E1.txt")).unwrap();
    assert_eq!(detail, "HTTP/1.1 200");
}

#[tokio::test]
async fn a_binary_target_points_at_the_binary_guide() {
    let dir = tempfile::tempdir().unwrap();
    let tool = InvestigationTool::new(dir.path());
    let out = ok(
        &tool,
        json!({"op": "start", "title": "updater", "question": "What does the updater send?",
        "target_kind": "binary", "target": "/Applications/Foo.app"}),
    )
    .await;
    assert!(out["next"].as_str().unwrap().contains("binary-triage"));
}

#[tokio::test]
async fn concurrent_subagents_do_not_lose_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let (tool, id) = started(dir.path()).await;
    let tool = std::sync::Arc::new(tool);
    let calls = (0..12).map(|n| {
        let tool = tool.clone();
        tokio::spawn(async move {
            call(
                &tool,
                json!({"op": "evidence", "evidence_kind": "code", "summary": format!("note {n}")}),
            )
            .await
        })
    });
    for call in calls {
        assert!(!call.await.unwrap().is_error);
    }
    let saved = Store::new(dir.path()).load(&id).unwrap();
    assert_eq!(saved.evidence.len(), 12);
}

#[tokio::test]
async fn the_descriptor_schema_lists_every_op() {
    let dir = tempfile::tempdir().unwrap();
    let tool = InvestigationTool::new(dir.path());
    let schema = tool.descriptor().input_schema.to_string();
    for op in [
        "start",
        "open",
        "list",
        "status",
        "phase",
        "hypothesis",
        "evidence",
        "model",
        "conclude",
        "pause",
        "gate",
    ] {
        assert!(schema.contains(&format!("\"{op}\"")), "{op} missing");
    }
}
