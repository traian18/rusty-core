//! Approach guide deliveries and outcomes survive in session history, so a
//! reopened run shows them (C30, C31); withheld notes and catalog
//! announcements are live-only.

use std::sync::Arc;

use rusty_protocol::approaches::{ApproachSource, DeliveryTrigger, RunOutcomeKind, WithheldReason};
use rusty_protocol::events::{AgentEvent, AgentEventEnvelope, EventVisibility};
use rusty_protocol::ids::{AgentId, EventId, RunId, SessionId, Timestamp};
use rusty_session_store::testing::MemoryStore;
use rusty_session_store::{
    validate_trailing_replay, GapPolicy, JsonlSessionStore, SessionCommitter, SessionStore,
};

fn envelope(session_id: SessionId, seq: u64, event: AgentEvent) -> AgentEventEnvelope {
    AgentEventEnvelope {
        event_id: EventId::new(),
        session_id,
        agent_id: AgentId::new(),
        parent_agent_id: None,
        run_id: Some(RunId::new()),
        agent_sequence: seq,
        session_sequence: None,
        timestamp: Timestamp::now(),
        visibility: EventVisibility::User,
        event,
    }
}

fn run_events() -> Vec<AgentEvent> {
    vec![
        AgentEvent::ApproachCatalogReady {
            guides: 8,
            problems: Vec::new(),
        },
        AgentEvent::ApproachGuideDelivered {
            id: "debug-failing-check".into(),
            version: 2,
            source: ApproachSource::Bundled,
            trigger: DeliveryTrigger::Signal,
            detail: "checks_without_progress".into(),
            tokens: 512,
            condensed: false,
            text:
                "[approach guide: debug-failing-check v2, because: checks_without_progress]\nSteps."
                    .into(),
        },
        AgentEvent::ApproachGuideWithheld {
            id: "refactor-safely".into(),
            trigger: DeliveryTrigger::Signal,
            reason: WithheldReason::Budget,
        },
        AgentEvent::ApproachGuideOutcome {
            id: "debug-failing-check".into(),
            version: 2,
            hash: "00ff".into(),
            trigger: DeliveryTrigger::Signal,
            model: Some("small-model".into()),
            outcome: RunOutcomeKind::Passed,
            failed_checks_after: 1,
            signals_after: 0,
        },
    ]
}

async fn replays_deliveries(store: Arc<dyn SessionStore>) {
    let session = SessionId::new();
    let committer = SessionCommitter::new(store.clone(), session);
    for (seq, event) in run_events().into_iter().enumerate() {
        committer
            .commit(envelope(session, seq as u64 + 1, event))
            .await
            .expect("commit");
    }

    let stored = store.load_session(session).await.expect("load");
    let trailing = validate_trailing_replay(&stored, GapPolicy::AllowEphemeralHoles)
        .expect("valid replay: live-only events leave holes");
    let kinds: Vec<&str> = trailing
        .iter()
        .map(|event| match &event.envelope.event {
            AgentEvent::ApproachGuideDelivered { .. } => "delivered",
            AgentEvent::ApproachGuideOutcome { .. } => "outcome",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, vec!["delivered", "outcome"]);
    match &trailing[0].envelope.event {
        AgentEvent::ApproachGuideDelivered { text, .. } => {
            assert!(text.starts_with("[approach guide: debug-failing-check v2"));
        }
        other => panic!("expected the delivery, got {other:?}"),
    }
}

#[tokio::test]
async fn memory_store_keeps_deliveries_and_outcomes() {
    replays_deliveries(Arc::new(MemoryStore::new())).await;
}

#[tokio::test]
async fn jsonl_store_keeps_deliveries_and_outcomes() {
    let dir = std::env::temp_dir().join(format!("rusty-approaches-{}", SessionId::new()));
    replays_deliveries(Arc::new(JsonlSessionStore::new(&dir))).await;
    let _ = std::fs::remove_dir_all(&dir);
}
