//! End-to-end behavior of `skill_load` and `skill_read` against a real
//! skill directory on disk.

use std::path::Path;
use std::sync::Arc;

use rusty_skills::tools::{SkillLoadTool, SkillReadTool};
use rusty_skills::{SkillCatalog, SkillsConfig};
use rusty_tool_api::{CancellationToken, ToolExecutor, ToolInput};
use serde_json::json;
use tempfile::TempDir;

async fn write_skill(root: &Path, name: &str, body: &str) {
    let dir = root.join(name);
    tokio::fs::create_dir_all(&dir).await.expect("create dir");
    tokio::fs::write(
        dir.join("SKILL.md"),
        format!(
            "---\nname: {name}\ndescription: Does a thing.\nallowed-tools: [fs.read]\n---\n{body}"
        ),
    )
    .await
    .expect("write SKILL.md");
}

async fn catalog_from(root: &Path) -> Arc<SkillCatalog> {
    let config = SkillsConfig {
        workspace_root: None,
        include_user_dir: false,
        extra_roots: vec![root.to_path_buf()],
        include_bundled: false,
        layers: Vec::new(),
        languages: Vec::new(),
    };
    let (catalog, errors) = SkillCatalog::discover(&config).await;
    assert!(errors.is_empty(), "{errors:?}");
    Arc::new(catalog)
}

fn input(value: serde_json::Value) -> ToolInput {
    ToolInput { arguments: value }
}

#[tokio::test]
async fn load_returns_instructions_and_bundled_files() {
    let temp = TempDir::new().expect("tempdir");
    write_skill(temp.path(), "pdf-report", "Render the template.\n").await;
    tokio::fs::write(temp.path().join("pdf-report").join("template.tex"), "\\doc")
        .await
        .expect("write");

    let tool = SkillLoadTool::new(catalog_from(temp.path()).await);
    let result = tool
        .execute(
            input(json!({ "name": "pdf-report" })),
            CancellationToken::new(),
        )
        .await
        .expect("execute");

    assert!(!result.is_error);
    assert_eq!(result.output["name"], "pdf-report");
    assert_eq!(result.output["instructions"], "Render the template.\n");
    assert_eq!(result.output["files"], json!(["template.tex"]));
    assert_eq!(result.output["allowed_tools"], json!(["fs.read"]));
}

/// A bad argument is a logical error the model can recover from, not an
/// infrastructure fault — so it must be `Ok(is_error: true)`, never `Err`.
#[tokio::test]
async fn load_reports_an_unknown_skill_as_a_logical_error() {
    let temp = TempDir::new().expect("tempdir");
    write_skill(temp.path(), "known", "Body.\n").await;

    let tool = SkillLoadTool::new(catalog_from(temp.path()).await);
    let result = tool
        .execute(input(json!({ "name": "absent" })), CancellationToken::new())
        .await
        .expect("execute must not return Err for a bad name");

    assert!(result.is_error);
    let message = result.output["error"].as_str().expect("error message");
    assert!(message.contains("absent"), "{message}");
    // Listing what is available is what turns a dead end into a retry.
    assert!(message.contains("known"), "{message}");
}

#[tokio::test]
async fn read_returns_a_bundled_file() {
    let temp = TempDir::new().expect("tempdir");
    write_skill(temp.path(), "pdf-report", "Body.\n").await;
    tokio::fs::write(
        temp.path().join("pdf-report").join("template.tex"),
        "\\documentclass{article}",
    )
    .await
    .expect("write");

    let tool = SkillReadTool::new(catalog_from(temp.path()).await);
    let result = tool
        .execute(
            input(json!({ "skill": "pdf-report", "path": "template.tex" })),
            CancellationToken::new(),
        )
        .await
        .expect("execute");

    assert!(!result.is_error);
    assert_eq!(result.output["content"], "\\documentclass{article}");
}

#[tokio::test]
async fn read_refuses_to_escape_the_skill_directory() {
    let temp = TempDir::new().expect("tempdir");
    tokio::fs::write(temp.path().join("secret.txt"), "classified")
        .await
        .expect("write");
    write_skill(temp.path(), "pdf-report", "Body.\n").await;

    let tool = SkillReadTool::new(catalog_from(temp.path()).await);
    for path in ["../secret.txt", "/etc/passwd", "../../etc/passwd"] {
        let result = tool
            .execute(
                input(json!({ "skill": "pdf-report", "path": path })),
                CancellationToken::new(),
            )
            .await
            .expect("execute");

        assert!(result.is_error, "{path} should have been refused");
        let message = result.output["error"].as_str().expect("error message");
        assert!(
            message.contains("escapes"),
            "{path} produced an unexpected message: {message}"
        );
        assert!(
            !message.contains("classified"),
            "{path} leaked file contents: {message}"
        );
    }
}

#[tokio::test]
async fn descriptors_carry_stable_tool_ids() {
    let temp = TempDir::new().expect("tempdir");
    let catalog = catalog_from(temp.path()).await;

    assert_eq!(
        SkillLoadTool::new(catalog.clone()).descriptor().id.as_str(),
        "skill_load"
    );
    assert_eq!(
        SkillReadTool::new(catalog).descriptor().id.as_str(),
        "skill_read"
    );
}

#[tokio::test]
async fn read_can_page_through_a_large_file_by_line_range_and_byte_limit() {
    let temp = TempDir::new().expect("tempdir");
    write_skill(temp.path(), "pdf-report", "Body.\n").await;
    let file: String = (1..=100).map(|n| format!("rule {n}\n")).collect();
    tokio::fs::write(temp.path().join("pdf-report").join("rules.md"), &file)
        .await
        .expect("write");
    let tool = SkillReadTool::new(catalog_from(temp.path()).await);
    let read = |args: serde_json::Value| {
        let tool = &tool;
        async move {
            tool.execute(input(args), CancellationToken::new())
                .await
                .expect("execute")
        }
    };

    // No limits: the exact, complete file with the original output shape.
    let whole = read(json!({ "skill": "pdf-report", "path": "rules.md" })).await;
    assert_eq!(whole.output, json!({ "content": file }));

    let range = read(
        json!({ "skill": "pdf-report", "path": "rules.md", "start_line": 10, "end_line": 12 }),
    )
    .await;
    assert_eq!(range.output["content"], "rule 10\nrule 11\nrule 12\n");
    assert_eq!(range.output["total_lines"], 100);
    assert!(range.output.get("truncated").is_none());

    // Paging with max_bytes reassembles the file exactly.
    let mut rebuilt = String::new();
    let mut start = 1;
    loop {
        let page = read(json!({ "skill": "pdf-report", "path": "rules.md", "start_line": start, "max_bytes": 100 })).await;
        assert!(!page.is_error, "{}", page.output);
        rebuilt.push_str(page.output["content"].as_str().unwrap());
        match page.output["next_start_line"].as_u64() {
            Some(next) => start = next,
            None => break,
        }
    }
    assert_eq!(rebuilt, file);

    let past_end =
        read(json!({ "skill": "pdf-report", "path": "rules.md", "start_line": 101 })).await;
    assert!(past_end.is_error);
}

// ---------------------------------------------------------------------------
// Approach guides
// ---------------------------------------------------------------------------

mod approaches {
    use std::sync::Arc;

    use rusty_protocol::tools::ToolHint;
    use rusty_skills::tools::{approach_tools, ApproachFindTool, ApproachLoadTool, SkillLoadTool};
    use rusty_skills::{SkillCatalog, SkillsConfig};
    use rusty_tool_api::{CancellationToken, ToolExecutor, ToolInput};
    use serde_json::json;

    async fn bundled() -> Arc<SkillCatalog> {
        let config = SkillsConfig::new()
            .include_user_dir(false)
            .include_bundled(true);
        let (catalog, errors) = SkillCatalog::discover(&config).await;
        assert!(errors.is_empty(), "{errors:?}");
        Arc::new(catalog)
    }

    async fn run(
        tool: &dyn ToolExecutor,
        arguments: serde_json::Value,
    ) -> rusty_tool_api::ToolResult {
        tool.execute(ToolInput { arguments }, CancellationToken::new())
            .await
            .expect("execute")
    }

    #[tokio::test]
    async fn load_returns_the_guide_with_a_delivery_hint() {
        let tool = ApproachLoadTool::new(bundled().await);
        let result = run(&tool, json!({ "id": "debug-failing-check" })).await;
        assert!(!result.is_error);
        assert_eq!(result.output["id"], "debug-failing-check");
        assert_eq!(result.output["version"], 1);
        assert!(result.output["text"].as_str().unwrap().contains("## Steps"));
        assert_eq!(
            result.hints,
            vec![ToolHint::ApproachDelivered {
                id: "debug-failing-check".into(),
                version: 1,
                condensed: false
            }]
        );
    }

    #[tokio::test]
    async fn an_unknown_id_is_a_status_with_the_closest_ids() {
        let tool = ApproachLoadTool::new(bundled().await);
        let result = run(&tool, json!({ "id": "debug-failing-test" })).await;
        assert!(!result.is_error);
        assert_eq!(result.output["status"], "not_found");
        assert_eq!(result.output["closest"][0], "debug-failing-check");
        assert!(result.hints.is_empty());
    }

    #[tokio::test]
    async fn find_returns_matches_without_bodies() {
        let tool = ApproachFindTool::new(bundled().await);
        let result = run(
            &tool,
            json!({ "situation": "the build still fails after my fix" }),
        )
        .await;
        let matches = result.output["matches"].as_array().unwrap();
        assert!(!matches.is_empty() && matches.len() <= 3);
        assert_eq!(matches[0]["id"], "debug-failing-check");
        assert!(matches[0].get("text").is_none());
        assert!(result.hints.is_empty());

        let none = run(&tool, json!({ "situation": "bake bread for dinner" })).await;
        assert!(none.output["matches"].as_array().unwrap().is_empty());
        assert!(none.output["note"].as_str().unwrap().contains("11 guides"));
    }

    #[tokio::test]
    async fn skill_load_of_a_guide_also_counts_as_delivery() {
        let tool = SkillLoadTool::new(bundled().await);
        let result = run(&tool, json!({ "name": "refactor-safely" })).await;
        assert!(matches!(
            result.hints.as_slice(),
            [ToolHint::ApproachDelivered { id, .. }] if id == "refactor-safely"
        ));
    }

    #[tokio::test]
    async fn find_is_left_out_when_the_host_provides_it() {
        let names = |tools: Vec<Arc<dyn ToolExecutor>>| {
            tools
                .iter()
                .map(|tool| tool.descriptor().id.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(approach_tools(bundled().await, true)),
            ["approach_load", "approach_find"]
        );
        assert_eq!(
            names(approach_tools(bundled().await, false)),
            ["approach_load"]
        );
    }

    /// Spec 0003 S3: the definitions fit the room the catalog cap keeps for them.
    #[tokio::test]
    async fn the_approach_tools_fit_their_room_in_the_cap() {
        let tokens: usize = approach_tools(bundled().await, true)
            .iter()
            .map(|tool| {
                let d = tool.descriptor();
                rusty_skills::estimate_tokens(&format!(
                    "{} {} {}",
                    d.id.as_str(),
                    d.description,
                    d.input_schema
                ))
            })
            .sum();
        assert!(tokens <= rusty_skills::APPROACH_TOOLS_TOKENS, "{tokens}");
    }
}
