//! Running one attempt of a request while holding back its failure.
//!
//! Backends announce a failure on the event stream before returning it, and the runner ends the
//! run on that event. An attempt that may be retried must not reach it.

use std::sync::Arc;

use rusty_protocol::backend::{ExecutionError, ExecutionEvent, ExecutionRequest, ExecutionResult};
use rusty_runtime::traits::ExecutionBackend;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio_util::sync::CancellationToken;

/// As large as the runner's own event buffer.
const RELAY_BUFFER: usize = 1_024;

pub(super) struct Attempt {
    pub(super) result: Result<ExecutionResult, ExecutionError>,
    /// The failure event that was held back.
    pub(super) failure: Option<ExecutionEvent>,
    /// Whether the caller has already been sent part of an answer.
    pub(super) answered: bool,
}

/// Runs `request`, passing every event but a failure on to `sink`.
pub(super) async fn run_attempt(
    inner: &Arc<dyn ExecutionBackend>,
    request: ExecutionRequest,
    sink: &broadcast::Sender<ExecutionEvent>,
    cancel: &CancellationToken,
) -> Attempt {
    let (tx, mut events) = broadcast::channel(RELAY_BUFFER);
    let mut failure = None;
    let mut answered = false;
    let mut pass_on = |event: ExecutionEvent| {
        if matches!(event, ExecutionEvent::Error { .. }) {
            failure = Some(event);
            return;
        }
        answered |= !matches!(event, ExecutionEvent::UsageUpdate { .. });
        let _ = sink.send(event);
    };
    let result = {
        let running = inner.execute(request, tx, cancel.clone());
        tokio::pin!(running);
        loop {
            tokio::select! {
                // The channel drops its oldest events when it is not drained in time.
                biased;
                event = events.recv() => match event {
                    Ok(event) => pass_on(event),
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break running.await,
                },
                result = &mut running => break result,
            }
        }
    };
    // A backend may have handed its sender on; what it sends last is still part of this attempt.
    loop {
        tokio::select! {
            biased;
            event = events.recv() => match event {
                Ok(event) => pass_on(event),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            },
            _ = cancel.cancelled() => break,
        }
    }
    Attempt {
        result,
        failure,
        answered,
    }
}
