//! How much output a request may ask for.
//!
//! Providers count the requested output against the same window as the input, so a request that
//! asks for more output than its model has room for is rejected however short its history is.

use rusty_protocol::backend::ExecutionRequest;

use crate::providers::estimate_tokens;

/// Output a request keeps asking for even when the estimate leaves no room: the estimate can be
/// high, and extended thinking needs a minimum.
pub(super) const MIN_OUTPUT_TOKENS: u64 = 4_096;
/// Room left for the message framing the estimate does not count.
const FRAMING_TOKENS: u64 = 1_024;

/// Lowers `max_tokens` to what `window` has left after the input. The input is taken a third
/// larger than estimated: code and JSON run closer to three characters per token than to four.
/// Returns whether it changed.
pub(super) fn fit_output(request: &mut ExecutionRequest, window: u64) -> bool {
    let input = estimate_tokens(request).tokens;
    let available = window.saturating_sub(input + input / 3 + FRAMING_TOKENS);
    cap_output(request, available.max(MIN_OUTPUT_TOKENS.min(window / 4)))
}

/// Lowers `max_tokens` to `most`. Returns whether it changed.
pub(super) fn cap_output(request: &mut ExecutionRequest, most: u64) -> bool {
    match request.params.max_tokens {
        Some(asked) if asked > most => {
            request.params.max_tokens = Some(most);
            true
        }
        _ => false,
    }
}
