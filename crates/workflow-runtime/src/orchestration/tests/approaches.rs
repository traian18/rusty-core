//! Agent steps that name approach guides (C14, C15): the guides are in the
//! step's first message, recorded as step deliveries, and an unknown id is
//! reported while the step still runs.

use std::sync::Mutex;

use rusty_protocol::approaches::{
    ApproachGuide, ApproachIndex, ApproachSettings, ApproachSource, DeliveryTrigger, WithheldReason,
};
use rusty_protocol::backend::{
    BackendCapabilities, BackendDescriptor, ExecutionError, ExecutionEvent, ExecutionRequest,
    ExecutionResult,
};
use rusty_protocol::events::AgentEvent;
use rusty_protocol::ids::{RequestId, SessionId};
use rusty_protocol::messages::ContentBlock;
use rusty_protocol::usage::{Cost, ModelUsage};
use rusty_runtime::session_runtime::{ApproachRefresh, ApproachRefresher, SessionRuntime};
use rusty_runtime::testing::{FakeBackend, FakeToolRegistry};
use rusty_runtime::traits::{EventSink, ExecutionBackend};
use rusty_runtime::workspace::FakeWorkspace;
use tokio::sync::broadcast;

use super::*;
use crate::session_agent_executor::IsolatedSessionAgentExecutor;

struct NoopSink;
impl EventSink for NoopSink {
    fn send(&self, _: rusty_protocol::events::AgentEventEnvelope) {}
}

struct Catalog;

#[async_trait]
impl ApproachRefresher for Catalog {
    async fn refresh(&self) -> ApproachRefresh {
        ApproachRefresh {
            index: ApproachIndex {
                guides: vec![ApproachGuide {
                    id: "debug-check".into(),
                    version: 2,
                    title: "Debug a failing check".into(),
                    use_when: "A check keeps failing".into(),
                    triggers: Vec::new(),
                    languages: Vec::new(),
                    paths: Vec::new(),
                    priority: 50,
                    source: ApproachSource::Bundled,
                    body: "Reproduce first, then change one thing.".into(),
                    tokens: 10,
                    hash: "h".into(),
                }],
                settings: ApproachSettings::default(),
            },
            problems: Vec::new(),
            step: None,
        }
    }
}

struct Recording {
    inner: FakeBackend,
    requests: Arc<Mutex<Vec<ExecutionRequest>>>,
}

#[async_trait]
impl ExecutionBackend for Recording {
    fn descriptor(&self) -> BackendDescriptor {
        self.inner.descriptor()
    }

    fn capabilities(&self) -> BackendCapabilities {
        self.inner.capabilities()
    }

    async fn execute(
        &self,
        request: ExecutionRequest,
        sink: broadcast::Sender<ExecutionEvent>,
        cancel: CancellationToken,
    ) -> Result<ExecutionResult, ExecutionError> {
        self.requests.lock().unwrap().push(request.clone());
        self.inner.execute(request, sink, cancel).await
    }
}

fn answering_backend(requests: Arc<Mutex<Vec<ExecutionRequest>>>) -> Recording {
    let request_id = RequestId::new();
    let result = ExecutionResult {
        request_id,
        usage: ModelUsage::default(),
        cost: Cost::default(),
        finish_reason: "end_turn".into(),
    };
    Recording {
        inner: FakeBackend::new()
            .with_events(vec![
                ExecutionEvent::TextDelta {
                    request_id,
                    delta: report("completed").to_string(),
                },
                ExecutionEvent::Completed {
                    request_id,
                    result: result.clone(),
                },
            ])
            .with_result(result),
        requests,
    }
}

fn naming(ids: &[&str]) -> OrchestrationDefinition {
    let mut definition = default_orchestration_definition();
    for n in &mut definition.nodes {
        if let OrchestrationNodeKind::Agent(config) = &mut n.kind {
            config.approaches = ids.iter().map(|id| id.to_string()).collect();
        }
    }
    definition
}

fn first_prompt(request: &ExecutionRequest) -> String {
    request.messages[0]
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_step_starts_with_the_guides_it_names_and_reports_unknown_ones() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let parent = Arc::new(SessionRuntime::new(
        SessionId::new(),
        Arc::new(answering_backend(requests.clone())),
        Arc::new(FakeToolRegistry::new()),
        Arc::new(FakeWorkspace::new()),
        Arc::new(NoopSink),
    ));
    parent.set_approach_refresher(Arc::new(Catalog));
    let mut handle = OrchestrationRunner::new(
        compiled(naming(&["debug-check", "no-such-guide"])),
        Arc::new(IsolatedSessionAgentExecutor::new(parent)),
    )
    .with_available_tools(Vec::<String>::new())
    .start(run_id("guides"), input())
    .unwrap();
    let mut updates = handle.subscribe();
    let output = handle.wait().await.unwrap();
    assert_eq!(
        output.result.status,
        OrchestrationOutcome::Completed,
        "the step still runs: {:?}",
        output.result
    );

    let prompt = first_prompt(&requests.lock().unwrap()[0]);
    let guide = prompt
        .find("[approach guide: debug-check v2, for this step]\nReproduce first, then change one thing.")
        .expect("the guide is in the first message");
    let data = prompt.find("<workflow_input>").expect("input");
    assert!(
        guide < data,
        "guides come with the instructions, before the data"
    );
    assert!(!prompt.contains("no-such-guide"));

    let mut delivered = Vec::new();
    let mut withheld = Vec::new();
    while let Ok(update) = updates.try_recv() {
        if let OrchestrationUpdate::Agent(event) = update {
            match &event.envelope.event {
                AgentEvent::ApproachGuideDelivered {
                    id,
                    trigger,
                    detail,
                    ..
                } => delivered.push((id.clone(), *trigger, detail.clone())),
                AgentEvent::ApproachGuideWithheld { id, reason, .. } => {
                    withheld.push((id.clone(), *reason))
                }
                _ => {}
            }
        }
    }
    assert_eq!(
        delivered,
        vec![(
            "debug-check".into(),
            DeliveryTrigger::Step,
            "execute".into()
        )]
    );
    assert_eq!(
        withheld,
        vec![("no-such-guide".into(), WithheldReason::UnknownId)]
    );
}

#[tokio::test]
async fn a_step_without_guides_has_an_unchanged_prompt() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let parent = Arc::new(SessionRuntime::new(
        SessionId::new(),
        Arc::new(answering_backend(requests.clone())),
        Arc::new(FakeToolRegistry::new()),
        Arc::new(FakeWorkspace::new()),
        Arc::new(NoopSink),
    ));
    parent.set_approach_refresher(Arc::new(Catalog));
    let handle = OrchestrationRunner::new(
        compiled(naming(&[])),
        Arc::new(IsolatedSessionAgentExecutor::new(parent)),
    )
    .with_available_tools(Vec::<String>::new())
    .start(run_id("plain"), input())
    .unwrap();
    handle.wait().await.unwrap();
    let prompt = first_prompt(&requests.lock().unwrap()[0]);
    assert!(!prompt.contains("approach guide"), "{prompt}");
}
