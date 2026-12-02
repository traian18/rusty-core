//! How many tokens a request sent, whatever the provider's convention.

/// The prompt size of one request. Providers disagree on `input_tokens`:
/// OpenAI, Codex and Gemini count cached input in it (the cache fields are a
/// part of it), Anthropic leaves cached input out (the cache fields come on
/// top). Cached input larger than `input_tokens` can only be the second
/// convention, so it is added; otherwise `input_tokens` is taken as the
/// whole, which in the second convention undercounts by less than half.
pub fn prompt_tokens(
    input: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
) -> Option<u64> {
    let input = input?;
    let cached = cache_read
        .unwrap_or(0)
        .saturating_add(cache_write.unwrap_or(0));
    Some(if cached > input {
        input.saturating_add(cached)
    } else {
        input
    })
}
