//! Integration test: the approach guide catalog is rebuilt between runs and
//! fixed within one (C1, C8). A guide written while a run is active reaches
//! the prompt of the next run, not of the rest of the current one.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use rusty_engine::{Harness, SkillsConfig};
use rusty_protocol::approaches::ApproachSettings;
use rusty_protocol::backend::{
    BackendCapabilities, BackendDescriptor, ExecutionError, ExecutionEvent, ExecutionRequest,
    ExecutionResult,
};
use rusty_protocol::events::AgentEvent;
use rusty_protocol::ids::{BackendId, ToolCallId};
use rusty_protocol::tools::ToolCall;
use rusty_protocol::usage::{Cost, ModelUsage};
use rusty_runtime::traits::{ExecutionBackend, SimpleToolRegistry};
use tempfile::TempDir;

/// First request: loads `guide-a` and, while the run is active, writes
/// `guide-b` to disk. Every later request ends its turn.
struct EditingBackend {
    root: PathBuf,
    seen: Mutex<Vec<ExecutionRequest>>,
}

#[async_trait]
impl ExecutionBackend for EditingBackend {
    fn descriptor(&self) -> BackendDescriptor {
        BackendDescriptor {
            id: BackendId::new(),
            name: "editing".to_string(),
            description: "test double".to_string(),
            capabilities: BackendCapabilities::default(),
        }
    }

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities::default()
    }

    async fn execute(
        &self,
        request: ExecutionRequest,
        sink: broadcast::Sender<ExecutionEvent>,
        _cancel: CancellationToken,
    ) -> Result<ExecutionResult, ExecutionError> {
        let request_id = request.request_id;
        let first = {
            let mut seen = self.seen.lock().unwrap();
            seen.push(request);
            seen.len() == 1
        };
        let mut finish_reason = "end_turn";
        if first {
            write_guide(&self.root, "guide-b").await;
            let _ = sink.send(ExecutionEvent::ToolCallRequested {
                request_id,
                call: ToolCall {
                    id: ToolCallId::new(),
                    name: "approach.load".to_string(),
                    arguments: serde_json::json!({ "id": "guide-a" }),
                },
            });
            finish_reason = "tool_use";
        }
        Ok(ExecutionResult {
            request_id,
            usage: ModelUsage::default(),
            cost: Cost::default(),
            finish_reason: finish_reason.to_string(),
        })
    }
}

async fn write_guide(root: &Path, name: &str) {
    let dir = root.join(name);
    tokio::fs::create_dir_all(&dir).await.expect("create dir");
    tokio::fs::write(
        dir.join("SKILL.md"),
        format!(
            "---\nname: {name}\ndescription: When {name} applies\nkind: approach\n\
             title: Title of {name}\ntriggers: [signal:checks_without_progress]\n---\n\
             Steps for {name}.\n"
        ),
    )
    .await
    .expect("write SKILL.md");
}

fn skills_config(root: &Path) -> SkillsConfig {
    SkillsConfig {
        workspace_root: None,
        include_user_dir: false,
        extra_roots: vec![root.to_path_buf()],
        include_bundled: false,
        layers: Vec::new(),
        languages: Vec::new(),
    }
}

async fn wait_for(
    events: &mut broadcast::Receiver<rusty_protocol::events::AgentEventEnvelope>,
    seen: &mut Vec<AgentEvent>,
    finished_runs: usize,
) {
    for _ in 0..100 {
        while let Ok(envelope) = events.try_recv() {
            seen.push(envelope.event);
        }
        let finished = seen
            .iter()
            .filter(|event| matches!(event, AgentEvent::Completed { .. }))
            .count();
        if finished >= finished_runs {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("run did not finish: {seen:#?}");
}

#[tokio::test]
async fn a_guide_written_during_a_run_reaches_the_next_run_only() {
    let temp = TempDir::new().expect("tempdir");
    write_guide(temp.path(), "guide-a").await;
    let backend = Arc::new(EditingBackend {
        root: temp.path().to_path_buf(),
        seen: Mutex::new(Vec::new()),
    });
    let handle = Harness::new()
        .session()
        .backend(backend.clone())
        .tools(Arc::new(SimpleToolRegistry::new()))
        .skills(skills_config(temp.path()))
        .approaches(ApproachSettings::default())
        .start()
        .await
        .expect("session starts");
    let mut events = handle.subscribe();
    let mut seen = Vec::new();

    handle.send("first").await.expect("send");
    wait_for(&mut events, &mut seen, 1).await;
    handle.send("second").await.expect("send");
    wait_for(&mut events, &mut seen, 2).await;

    let requests = backend.seen.lock().unwrap().clone();
    assert_eq!(requests.len(), 3, "two requests in run one, one in run two");
    assert!(requests[0].system_prompt.contains("guide-a"));
    assert!(
        !requests[1].system_prompt.contains("guide-b"),
        "the catalog changed within a run: {}",
        requests[1].system_prompt
    );
    assert!(
        requests[2].system_prompt.contains("guide-b"),
        "the next run did not see the new guide: {}",
        requests[2].system_prompt
    );

    let ready: Vec<u32> = seen
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ApproachCatalogReady { guides, .. } => Some(*guides),
            _ => None,
        })
        .collect();
    assert_eq!(
        ready,
        vec![1, 2],
        "each run announces its catalog: {seen:#?}"
    );

    // S4: the delivery and the guide written mid-run leave the prefix alone.
    assert!(seen
        .iter()
        .any(|event| matches!(event, AgentEvent::ApproachGuideDelivered { .. })));
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event, AgentEvent::PromptPrefixChanged { .. })),
        "{seen:#?}"
    );
}

#[tokio::test]
async fn approach_tools_are_registered_and_find_can_be_left_to_the_host() {
    let temp = TempDir::new().expect("tempdir");
    write_guide(temp.path(), "guide-a").await;
    let registry = Arc::new(SimpleToolRegistry::new());
    let _handle = Harness::new()
        .session()
        .backend(Arc::new(EditingBackend {
            root: temp.path().to_path_buf(),
            seen: Mutex::new(Vec::new()),
        }))
        .tools(registry.clone())
        .skills(skills_config(temp.path()))
        .approaches(ApproachSettings {
            host_find: true,
            ..ApproachSettings::default()
        })
        .start()
        .await
        .expect("session starts");
    let names: Vec<String> = rusty_runtime::traits::ToolRegistry::descriptors(registry.as_ref())
        .into_iter()
        .map(|descriptor| descriptor.id.to_string())
        .collect();
    assert!(
        names.iter().any(|name| name == "approach.load"),
        "{names:?}"
    );
    assert!(
        !names.iter().any(|name| name == "approach.find"),
        "{names:?}"
    );
}
