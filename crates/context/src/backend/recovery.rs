//! What to send after a provider said the request does not fit its model's window.

use rusty_protocol::backend::{ExecutionError, ExecutionEvent, ExecutionRequest};
use rusty_protocol::messages::repair_tool_history;

use super::output::{cap_output, fit_output, MIN_OUTPUT_TOKENS};
use super::relay::Attempt;
use crate::compaction::{shrink_to, Retention};
use crate::overflow::{is_context_overflow, reported_window};
use crate::policy::{ContextDecision, ContextPolicy};
use crate::providers::{estimate_tokens, fixed_chars, APPROX_CHARS_PER_TOKEN};
use crate::windows::ModelWindows;

/// Attempts after the first one.
pub(super) const MAX_RECOVERIES: usize = 3;
/// The code of a failure no attempt could recover from.
pub const CONTEXT_OVERFLOW_CODE: &str = "CONTEXT_OVERFLOW";
/// Output asked for when the provider did not say how large the window is.
const CAUTIOUS_OUTPUT_TOKENS: u64 = 8_192;
/// The history is never shrunk below this.
const MIN_MESSAGE_CHARS: usize = 4_000;

/// Whether the attempt was rejected for its size before any of its answer was sent.
pub(super) fn can_recover(attempt: &Attempt) -> bool {
    !attempt.answered && matches!(&attempt.result, Err(error) if is_context_overflow(error))
}

/// A smaller version of `request`, or `None` when there is nothing left to take away.
///
/// A window the provider names is remembered for the model's later requests. Without one the
/// requested output goes first, which costs the conversation nothing, and then half the input.
pub(super) fn smaller_request(
    mut request: ExecutionRequest,
    error: &ExecutionError,
    windows: &ModelWindows,
    policy: ContextPolicy,
) -> Option<ExecutionRequest> {
    let model = request.params.model.clone();
    let before = estimate_tokens(&request).tokens;
    let output_lowered = match reported_window(error) {
        Some(window) => {
            windows.learn(model.as_deref(), window);
            if needs_shrinking(policy, window, &request) {
                shrink_input(&mut request, emergency_target(policy, window));
            }
            fit_output(&mut request, window)
        }
        None => cap_output(&mut request, CAUTIOUS_OUTPUT_TOKENS),
    };
    let mut changed = output_lowered || estimate_tokens(&request).tokens < before;
    if !changed {
        shrink_input(&mut request, before / 2);
        cap_output(&mut request, MIN_OUTPUT_TOKENS);
        changed = estimate_tokens(&request).tokens < before;
    }
    request.messages = repair_tool_history(request.messages);
    changed.then_some(request)
}

/// Whether the input is what does not fit, rather than the output asked for on top of it.
fn needs_shrinking(policy: ContextPolicy, window: u64, request: &ExecutionRequest) -> bool {
    !matches!(
        policy.evaluate(Some(window), estimate_tokens(request)),
        ContextDecision::Proceed { .. }
    )
}

/// Input tokens to aim for, far enough below the window to absorb a low estimate.
fn emergency_target(policy: ContextPolicy, window: u64) -> u64 {
    let budget = (window * u64::from(policy.safe_window_percent) / 100)
        .saturating_sub(policy.reserved_output_tokens)
        // Windows too small for the usual output reserve.
        .max(window / 2);
    policy.target_tokens(budget, true)
}

fn shrink_input(request: &mut ExecutionRequest, target_tokens: u64) {
    let target_chars = (target_tokens as usize).saturating_mul(APPROX_CHARS_PER_TOKEN);
    let message_chars = target_chars
        .saturating_sub(fixed_chars(request))
        .max(MIN_MESSAGE_CHARS);
    let retention = Retention {
        anchor_first_user: true,
        ..Retention::default()
    };
    shrink_to(&mut request.messages, message_chars, &retention);
}

/// The overflow as the user should read it, once nothing more can be taken away.
pub(super) fn explain(
    request: &ExecutionRequest,
    error: ExecutionError,
    recoveries: usize,
) -> ExecutionError {
    let provider = match &error {
        ExecutionError::BackendError { message, .. }
        | ExecutionError::InvalidRequest { message } => message.clone(),
        other => format!("{other:?}"),
    };
    let model = request.params.model.as_deref().unwrap_or("this model");
    let fixed = fixed_chars(request) / APPROX_CHARS_PER_TOKEN;
    let tried = if recoveries == 0 {
        "and there was nothing left to shorten"
    } else {
        "even after it was shortened"
    };
    ExecutionError::BackendError {
        message: format!(
            "The request does not fit the context window of {model}, {tried}. Its instructions and tools alone take about {fixed} tokens. Choose a model with a larger context window, turn off MCP servers you do not need, or start a new chat. The provider said: {provider}"
        ),
        code: CONTEXT_OVERFLOW_CODE.to_string(),
    }
}

/// `attempt`'s failure event, carrying `error`.
pub(super) fn failure_event(
    attempt_failure: Option<ExecutionEvent>,
    error: &ExecutionError,
) -> Option<ExecutionEvent> {
    match attempt_failure {
        Some(ExecutionEvent::Error { request_id, .. }) => Some(ExecutionEvent::Error {
            request_id,
            error: error.clone(),
        }),
        other => other,
    }
}

#[cfg(test)]
mod tests;
