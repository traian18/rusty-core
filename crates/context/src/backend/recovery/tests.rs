//! Recovery against a provider that enforces its window the way real ones do: input and requested
//! output count together, and the rejection is announced on the event stream before it returns.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use rusty_protocol::backend::{BackendCapabilities, BackendDescriptor, ExecutionResult};
use rusty_protocol::ids::{BackendId, MessageId, RequestId, RunId, Timestamp};
use rusty_protocol::messages::{AgentMessage, ContentBlock, MessageRole};
use rusty_protocol::usage::{Cost, ModelUsage};
use rusty_runtime::traits::ExecutionBackend;
use rusty_runtime::workspace::FakeWorkspace;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::backend::ContextAssemblingBackend;
use crate::providers::{ChainedContextProvider, PolicyDrivenCompactionProvider};

/// Denser than the estimate's four characters per token, as code is.
const REAL_CHARS_PER_TOKEN: usize = 3;

struct WindowedProvider {
    window: u64,
    names_window: bool,
    /// Streams this much of an answer before rejecting.
    answer_first: bool,
    seen: Mutex<Vec<ExecutionRequest>>,
}

impl WindowedProvider {
    fn new(window: u64) -> Self {
        Self {
            window,
            names_window: true,
            answer_first: false,
            seen: Mutex::default(),
        }
    }

    fn needs(request: &ExecutionRequest) -> u64 {
        let chars = fixed_chars(request) + crate::compaction::chars_of(&request.messages);
        (chars / REAL_CHARS_PER_TOKEN) as u64 + request.params.max_tokens.unwrap_or(0)
    }

    fn requests(&self) -> Vec<ExecutionRequest> {
        self.seen.lock().unwrap().clone()
    }
}

#[async_trait]
impl ExecutionBackend for WindowedProvider {
    fn descriptor(&self) -> BackendDescriptor {
        BackendDescriptor {
            id: BackendId::new(),
            name: "windowed".into(),
            description: String::new(),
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
        self.seen.lock().unwrap().push(request.clone());
        let request_id = request.request_id;
        let needs = Self::needs(&request);
        if needs > self.window {
            if self.answer_first {
                let _ = sink.send(ExecutionEvent::TextDelta {
                    request_id,
                    delta: "partial".into(),
                });
            }
            let message = if self.names_window {
                format!(
                    "This model's maximum context length is {} tokens. However, you requested {needs} tokens.",
                    self.window
                )
            } else {
                "Your input exceeds the context window of this model.".into()
            };
            let error = ExecutionError::BackendError {
                message,
                code: "400".into(),
            };
            let _ = sink.send(ExecutionEvent::Error {
                request_id,
                error: error.clone(),
            });
            return Err(error);
        }
        let result = ExecutionResult {
            request_id,
            usage: ModelUsage::default(),
            cost: Cost::default(),
            finish_reason: "end_turn".into(),
        };
        let _ = sink.send(ExecutionEvent::TextDelta {
            request_id,
            delta: "answer".into(),
        });
        let _ = sink.send(ExecutionEvent::Completed {
            request_id,
            result: result.clone(),
        });
        Ok(result)
    }
}

fn message(role: MessageRole, text: String) -> AgentMessage {
    AgentMessage {
        id: MessageId::new(),
        role,
        content: vec![ContentBlock::Text { text }],
        created_at: Timestamp::now(),
    }
}

/// A request whose opening prompt carries `history_chars` of flattened chat, as the IDE sends it.
fn request(history_chars: usize, max_tokens: u64) -> ExecutionRequest {
    let mut request = ExecutionRequest {
        request_id: RequestId::new(),
        run_id: RunId::new(),
        system_prompt: "be helpful".into(),
        messages: vec![message(
            MessageRole::User,
            format!("{}THE QUESTION", "h".repeat(history_chars)),
        )],
        tools: vec![],
        extended_thinking: false,
        params: Default::default(),
    };
    request.params.model = Some("m".into());
    request.params.max_tokens = Some(max_tokens);
    request
}

struct Outcome {
    result: Result<ExecutionResult, ExecutionError>,
    events: Vec<ExecutionEvent>,
}

fn wrapped(
    provider: &Arc<WindowedProvider>,
    windows: Arc<ModelWindows>,
) -> ContextAssemblingBackend {
    let compaction = PolicyDrivenCompactionProvider::new(
        Arc::new(ChainedContextProvider::new(vec![])),
        ContextPolicy::default(),
        None,
        12,
        400_000,
    )
    .with_anchor_first_user_message(true)
    .with_model_windows(windows.clone());
    ContextAssemblingBackend::new(
        provider.clone(),
        Arc::new(compaction),
        Arc::new(FakeWorkspace::new()),
    )
    .with_model_windows(windows)
}

async fn send(backend: &ContextAssemblingBackend, request: ExecutionRequest) -> Outcome {
    let (tx, mut rx) = broadcast::channel(64);
    let result = backend.execute(request, tx, CancellationToken::new()).await;
    let mut events = Vec::new();
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    Outcome { result, events }
}

fn ends_with_the_question(request: &ExecutionRequest) -> bool {
    matches!(&request.messages[0].content[0], ContentBlock::Text { text } if text.ends_with("THE QUESTION"))
}

#[tokio::test]
async fn a_smaller_window_nobody_knew_is_recovered_from_and_the_failure_stays_hidden() {
    let provider = Arc::new(WindowedProvider::new(32_000));
    let backend = wrapped(&provider, Arc::new(ModelWindows::new(None)));
    let outcome = send(&backend, request(300_000, 128_000)).await;
    assert!(outcome.result.is_ok(), "{:?}", outcome.result);
    let sent = provider.requests();
    assert_eq!(sent.len(), 2, "one rejection, one retry");
    assert!(ends_with_the_question(&sent[1]));
    assert!(
        !outcome
            .events
            .iter()
            .any(|event| matches!(event, ExecutionEvent::Error { .. })),
        "the runner ends the run on a failure event: {:?}",
        outcome.events
    );
    assert!(matches!(
        outcome.events.last(),
        Some(ExecutionEvent::Completed { .. })
    ));
}

#[tokio::test]
async fn the_reported_window_applies_to_later_requests_without_another_rejection() {
    let provider = Arc::new(WindowedProvider::new(32_000));
    let backend = wrapped(&provider, Arc::new(ModelWindows::new(None)));
    send(&backend, request(300_000, 128_000)).await;
    let outcome = send(&backend, request(300_000, 128_000)).await;
    assert!(outcome.result.is_ok());
    assert_eq!(
        provider.requests().len(),
        3,
        "the second request fits at once"
    );
}

#[tokio::test]
async fn a_known_window_is_never_exceeded_in_the_first_place() {
    // The case of switching a long chat to a smaller model: one huge prompt and 128k of output.
    let provider = Arc::new(WindowedProvider::new(32_000));
    let backend = wrapped(&provider, Arc::new(ModelWindows::new(Some(32_000))));
    let outcome = send(&backend, request(300_000, 128_000)).await;
    assert!(outcome.result.is_ok(), "{:?}", outcome.result);
    assert_eq!(provider.requests().len(), 1);
    assert!(ends_with_the_question(&provider.requests()[0]));
}

#[tokio::test]
async fn output_that_does_not_fit_costs_no_history() {
    let provider = Arc::new(WindowedProvider::new(128_000));
    let backend = wrapped(&provider, Arc::new(ModelWindows::new(None)));
    let outcome = send(&backend, request(9_000, 128_000)).await;
    assert!(outcome.result.is_ok());
    let sent = provider.requests();
    assert_eq!(sent.len(), 2);
    assert_eq!(
        fixed_chars(&sent[0]) + crate::compaction::chars_of(&sent[0].messages),
        fixed_chars(&sent[1]) + crate::compaction::chars_of(&sent[1].messages),
    );
    assert!(sent[1].params.max_tokens.unwrap() < 128_000);
}

#[tokio::test]
async fn a_provider_that_does_not_name_its_window_is_still_recovered_from() {
    let provider = Arc::new(WindowedProvider {
        names_window: false,
        ..WindowedProvider::new(32_000)
    });
    let backend = wrapped(&provider, Arc::new(ModelWindows::new(None)));
    let outcome = send(&backend, request(200_000, 128_000)).await;
    assert!(outcome.result.is_ok(), "{:?}", outcome.result);
}

#[tokio::test]
async fn a_wrong_catalogue_window_is_corrected() {
    let provider = Arc::new(WindowedProvider::new(32_000));
    let backend = wrapped(&provider, Arc::new(ModelWindows::new(Some(200_000))));
    let outcome = send(&backend, request(300_000, 64_000)).await;
    assert!(outcome.result.is_ok(), "{:?}", outcome.result);
}

#[tokio::test]
async fn switching_models_mid_session_sizes_for_the_new_one() {
    let provider = Arc::new(WindowedProvider::new(32_000));
    let windows =
        Arc::new(ModelWindows::new(Some(400_000)).with_models([("small".to_string(), 32_000)]));
    let backend = wrapped(&provider, windows);
    let mut on_small = request(300_000, 128_000);
    on_small.params.model = Some("small".into());
    let outcome = send(&backend, on_small).await;
    assert!(outcome.result.is_ok(), "{:?}", outcome.result);
    assert_eq!(provider.requests().len(), 1);
}

#[tokio::test]
async fn a_partly_sent_answer_is_never_sent_again() {
    let provider = Arc::new(WindowedProvider {
        answer_first: true,
        ..WindowedProvider::new(32_000)
    });
    let backend = wrapped(&provider, Arc::new(ModelWindows::new(None)));
    let outcome = send(&backend, request(300_000, 128_000)).await;
    assert!(outcome.result.is_err());
    assert_eq!(provider.requests().len(), 1);
    assert!(matches!(
        outcome.events.last(),
        Some(ExecutionEvent::Error { .. })
    ));
}

#[tokio::test]
async fn instructions_larger_than_the_window_end_in_an_explanation() {
    let provider = Arc::new(WindowedProvider::new(8_000));
    let backend = wrapped(&provider, Arc::new(ModelWindows::new(None)));
    let mut too_large = request(10_000, 128_000);
    too_large.system_prompt = "i".repeat(60_000);
    let outcome = send(&backend, too_large).await;
    let Err(ExecutionError::BackendError { message, code }) = outcome.result else {
        panic!("expected a failure");
    };
    assert_eq!(code, CONTEXT_OVERFLOW_CODE);
    assert!(message.contains("take about 15000 tokens"), "{message}");
    assert!(
        message.contains("maximum context length is 8000"),
        "{message}"
    );
    let failures = outcome
        .events
        .iter()
        .filter(|event| matches!(event, ExecutionEvent::Error { .. }))
        .count();
    assert_eq!(failures, 1, "announced once");
    assert!(provider.requests().len() <= MAX_RECOVERIES + 1);
}

#[tokio::test]
async fn tiny_windows_are_sized_for_too() {
    let provider = Arc::new(WindowedProvider::new(8_192));
    let backend = wrapped(&provider, Arc::new(ModelWindows::new(Some(8_192))));
    let outcome = send(&backend, request(60_000, 128_000)).await;
    assert!(outcome.result.is_ok(), "{:?}", outcome.result);
    assert_eq!(provider.requests().len(), 1);
}
