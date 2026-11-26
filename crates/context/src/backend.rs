//! [`ContextAssemblingBackend`]: wraps an `ExecutionBackend`, running every
//! request through a [`ContextProvider`] first.
//!
//! Mirrors `ToolAdvertisingBackend` in
//! `crates/rusty-engine/src/session_builder.rs`, which wraps a backend to
//! rewrite `request.tools` before delegating — this is the identical
//! decorator shape applied to `system_prompt`/`messages` instead, and is why
//! context assembly needs zero changes to `rusty-agent-core` or `agent_runner.rs`:
//! it's purely a backend-wrapping concern applied at
//! `SessionBuilder::start()` time (see `rusty-engine`'s
//! `SessionBuilder::context_provider`).
//!
//! It also keeps a request inside its model's window to the end: the output it asks for is fitted
//! to the room that is left, and a request the provider still rejects for its size is shortened
//! and sent again.

use std::sync::Arc;

use async_trait::async_trait;
use rusty_protocol::events::AgentEvent;
use rusty_runtime::traits::{
    ExecutionBackend, RequestObservationBindings, RequestObservationPublisher, Workspace,
};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::policy::ContextPolicy;
use crate::provider::{
    ContextObservation, ContextObservationOrigin, ContextObservationPublisher, ContextProvider,
    TrustedModelWindow,
};
use crate::providers::estimate_tokens;
use crate::visibility::{context_update, outcome_of, CompactionOperation};
use crate::windows::ModelWindows;
use rusty_protocol::backend::{
    BackendCapabilities, BackendDescriptor, ExecutionError, ExecutionEvent, ExecutionRequest,
    ExecutionResult,
};
use rusty_protocol::events::CompactionType;

mod output;
mod recovery;
mod relay;

pub use recovery::CONTEXT_OVERFLOW_CODE;

pub struct ContextAssemblingBackend {
    inner: Arc<dyn ExecutionBackend>,
    provider: Arc<dyn ContextProvider>,
    workspace: Arc<dyn Workspace>,
    observation_bindings: RequestObservationBindings,
    /// The session's model and its catalogue window, when the host resolved both.
    trusted_model_window: Option<TrustedModelWindow>,
    policy: ContextPolicy,
    windows: Arc<ModelWindows>,
}

impl ContextAssemblingBackend {
    pub fn new(
        inner: Arc<dyn ExecutionBackend>,
        provider: Arc<dyn ContextProvider>,
        workspace: Arc<dyn Workspace>,
    ) -> Self {
        Self {
            inner,
            provider,
            workspace,
            observation_bindings: RequestObservationBindings::default(),
            trusted_model_window: None,
            policy: ContextPolicy::default(),
            windows: Arc::default(),
        }
    }

    pub fn with_observation_bindings(mut self, bindings: RequestObservationBindings) -> Self {
        self.observation_bindings = bindings;
        self
    }

    /// The window of the session's resolved model. An estimate is reported only for requests
    /// that run on this model; without it every request's estimate is unavailable.
    pub fn with_trusted_model_window(mut self, window: Option<TrustedModelWindow>) -> Self {
        self.trusted_model_window = window;
        self
    }

    /// The context windows requests are sized against; share them with the session's providers.
    pub fn with_model_windows(mut self, windows: Arc<ModelWindows>) -> Self {
        self.windows = windows;
        self
    }

    /// The observation for a request the runner bound at dispatch, if it did.
    fn observation(&self, request: &ExecutionRequest) -> Option<ContextObservation> {
        let binding = self.observation_bindings.get(request.request_id)?;
        Some(ContextObservation {
            origin: ContextObservationOrigin {
                session_id: binding.session_id,
                agent_id: binding.agent_id,
                parent_agent_id: binding.parent_agent_id,
                run_id: binding.run_id,
                request_id: binding.request_id,
            },
            request_start_order: binding.request_start_order,
            trusted_model_window: self.trusted_window(),
            session_cancellation: binding.session_cancellation.clone(),
            publisher: Arc::new(PublisherAdapter {
                publisher: binding.publisher.clone(),
                run_id: binding.run_id,
            }),
        })
    }

    /// The trusted window, or the smaller one the provider reported for its model since.
    fn trusted_window(&self) -> Option<TrustedModelWindow> {
        let trusted = self.trusted_model_window.as_ref()?;
        let model_window = self
            .windows
            .limited(Some(&trusted.model), Some(trusted.model_window))?;
        Some(TrustedModelWindow {
            model: trusted.model.clone(),
            model_window,
        })
    }

    /// The estimate describes the request exactly as it goes to the model.
    async fn publish_estimate(
        &self,
        request: &ExecutionRequest,
        observation: Option<&ContextObservation>,
    ) {
        if let Some(observation) = observation {
            let update = context_update(request, observation, self.policy);
            observation.publisher.publish(update).await;
        }
    }

    /// Sends `request`; while the provider rejects it for its size, shortens it and sends it
    /// again. A failure that is final reaches `sink` as the backend would have sent it.
    async fn execute_recovering(
        &self,
        mut request: ExecutionRequest,
        mut observation: Option<ContextObservation>,
        sink: broadcast::Sender<ExecutionEvent>,
        cancel: CancellationToken,
    ) -> Result<ExecutionResult, ExecutionError> {
        let mut recoveries = 0;
        loop {
            let attempt = relay::run_attempt(&self.inner, request.clone(), &sink, &cancel).await;
            let error = match attempt.result {
                Err(ref error) if recovery::can_recover(&attempt) => error.clone(),
                result => {
                    if let Some(event) = attempt.failure {
                        let _ = sink.send(event);
                    }
                    return result;
                }
            };
            let smaller = (recoveries < recovery::MAX_RECOVERIES && !cancel.is_cancelled())
                .then(|| {
                    recovery::smaller_request(request.clone(), &error, &self.windows, self.policy)
                })
                .flatten();
            let Some(smaller) = smaller else {
                let error = recovery::explain(&request, error, recoveries);
                if let Some(event) = recovery::failure_event(attempt.failure, &error) {
                    let _ = sink.send(event);
                }
                return Err(error);
            };
            // What the provider reported about its window applies to the estimate too.
            observation = observation.map(|observation| ContextObservation {
                trusted_model_window: self.trusted_window(),
                ..observation
            });
            self.publish_recovery(&request, &smaller, observation.as_ref())
                .await;
            request = smaller;
            recoveries += 1;
        }
    }

    /// Reports a recovery that shortened the input as one standard compaction.
    async fn publish_recovery(
        &self,
        rejected: &ExecutionRequest,
        smaller: &ExecutionRequest,
        observation: Option<&ContextObservation>,
    ) {
        let Some(observation) = observation else {
            return;
        };
        let before = estimate_tokens(rejected).tokens;
        let after = estimate_tokens(smaller).tokens;
        if after < before {
            let operation =
                CompactionOperation::start(observation, CompactionType::Standard, Some(before))
                    .await;
            if let Some(operation) = operation {
                operation
                    .finish(outcome_of(Some(observation)), Some(after))
                    .await;
            }
        }
        self.publish_estimate(smaller, Some(observation)).await;
    }
}

#[async_trait]
impl ExecutionBackend for ContextAssemblingBackend {
    fn descriptor(&self) -> BackendDescriptor {
        self.inner.descriptor()
    }

    fn capabilities(&self) -> BackendCapabilities {
        self.inner.capabilities()
    }

    fn observation_bindings(&self) -> Option<RequestObservationBindings> {
        Some(self.observation_bindings.clone())
    }

    async fn execute(
        &self,
        request: ExecutionRequest,
        sink: broadcast::Sender<ExecutionEvent>,
        cancel: CancellationToken,
    ) -> Result<ExecutionResult, ExecutionError> {
        let observation = self.observation(&request);
        let assembly = async {
            match &observation {
                Some(observation) => {
                    self.provider
                        .assemble_with_observation(request, self.workspace.as_ref(), observation)
                        .await
                }
                None => {
                    self.provider
                        .assemble(request, self.workspace.as_ref())
                        .await
                }
            }
        };
        // A cancelled request must not wait for a slow provider: its dispatch binding is released
        // when this returns.
        let mut request = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(ExecutionError::Cancelled),
            request = assembly => request,
        };
        request.messages = rusty_protocol::messages::repair_tool_history(request.messages);
        if let Some(window) = self.windows.of(&request) {
            output::fit_output(&mut request, window);
        }
        self.publish_estimate(&request, observation.as_ref()).await;
        self.execute_recovering(request, observation, sink, cancel)
            .await
    }
}

struct PublisherAdapter {
    publisher: Arc<dyn RequestObservationPublisher>,
    run_id: rusty_protocol::ids::RunId,
}

#[async_trait]
impl ContextObservationPublisher for PublisherAdapter {
    async fn publish(&self, event: AgentEvent) -> bool {
        self.publisher.publish(event, self.run_id).await
    }
}

#[cfg(test)]
mod tests;
