//! Recognizing a provider's "this request does not fit the model's context window" rejection.
//!
//! Providers have no common error code for it, so the wording is matched. A rejection that is
//! missed only costs the recovery; one matched by mistake would shorten a conversation for
//! nothing, so rate limits and quotas are excluded first.

use rusty_protocol::backend::ExecutionError;

/// Lowercase fragments of context-window rejections, per provider.
const OVERFLOW_PHRASES: &[&str] = &[
    "prompt is too long",                     // Anthropic
    "request_too_large",                      // Anthropic (request size)
    "exceed context limit",                   // Anthropic (input plus max_tokens)
    "input is too long",                      // Bedrock
    "exceeds the context window",             // OpenAI, Codex
    "maximum context length",                 // OpenAI-compatible, OpenRouter, LiteLLM, Mistral
    "context_length_exceeded",                // OpenAI's code
    "context length exceeded",                // generic
    "exceeds the maximum number of tokens",   // Gemini
    "maximum prompt length",                  // xAI
    "reduce the length of the messages",      // Groq
    "maximum allowed input length",           // Poolside through OpenRouter
    "longer than the model's context length", // Together AI
    "available context size",                 // llama.cpp
    "greater than the context length",        // LM Studio
    "context window exceeds limit",           // MiniMax
    "exceeded model token limit",             // Kimi
    "configured context size",                // DS4
    "model_context_window_exceeded",          // z.ai
    "prompt too long",                        // Ollama
    "token limit exceeded",                   // generic
];

/// Fragments of errors about throughput, not about the size of one request.
const THROUGHPUT_PHRASES: &[&str] = &[
    "rate limit",
    "rate_limit",
    "too many requests",
    "tokens per min",
    "quota",
];

/// Text that comes right before the window's size in a rejection, most specific first.
const WINDOW_PREFIXES: &[&str] = &[
    "too large for model with ", // Mistral names the size before "maximum context length"
    " tokens > ",                // Anthropic: "213462 tokens > 200000 maximum"
    "maximum context length",    // OpenAI and compatible
    "maximum number of tokens allowed", // Gemini
    "maximum prompt length",     // xAI
    "maximum allowed input length", // Poolside
    "model's context length",    // Together AI
    "exceeded model token limit", // Kimi
    "configured context size",   // DS4
    "available context size",    // llama.cpp
    "n_ctx",                     // llama.cpp's error body
    "exceeds the limit of",      // GitHub Copilot
];

/// How far after its prefix a window's size may start.
const WINDOW_REACH: usize = 24;
/// Sizes outside this range are not a context window.
const PLAUSIBLE_WINDOW: std::ops::RangeInclusive<u64> = 1_000..=20_000_000;

/// Whether the provider rejected the request because it does not fit the context window.
pub fn is_context_overflow(error: &ExecutionError) -> bool {
    let Some(text) = error_text(error) else {
        return false;
    };
    if THROUGHPUT_PHRASES
        .iter()
        .any(|phrase| text.contains(phrase))
    {
        return false;
    }
    OVERFLOW_PHRASES.iter().any(|phrase| text.contains(phrase))
        || (text.contains("prompt token count") && text.contains("exceeds the limit of"))
}

/// The context window the rejection names, when it names one.
pub fn reported_window(error: &ExecutionError) -> Option<u64> {
    let text = error_text(error)?;
    // Anthropic: "input length and `max_tokens` exceed context limit: 188240 + 21333 > 200000".
    let sum_limit = text
        .split_once("exceed context limit")
        .and_then(|(_, rest)| rest.split_once('>'))
        .and_then(|(_, rest)| leading_number(rest));
    sum_limit
        .into_iter()
        .chain(WINDOW_PREFIXES.iter().filter_map(|prefix| {
            let (_, rest) = text.split_once(prefix)?;
            leading_number(rest)
        }))
        .find(|window| PLAUSIBLE_WINDOW.contains(window))
}

/// The lowercase text of an error that can describe a rejected request.
fn error_text(error: &ExecutionError) -> Option<String> {
    match error {
        ExecutionError::BackendError { message, code } => {
            Some(format!("{message} {code}").to_lowercase())
        }
        ExecutionError::InvalidRequest { message } => Some(message.to_lowercase()),
        ExecutionError::RateLimited { .. }
        | ExecutionError::Cancelled
        | ExecutionError::Timeout
        | ExecutionError::UnsupportedCapability { .. } => None,
    }
}

/// The first number in `text` (thousands separators allowed), if it starts close enough.
fn leading_number(text: &str) -> Option<u64> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    if start > WINDOW_REACH {
        return None;
    }
    let digits: String = text[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .filter(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests;
