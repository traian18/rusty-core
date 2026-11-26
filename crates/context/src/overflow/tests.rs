use super::*;

fn backend(message: &str) -> ExecutionError {
    ExecutionError::BackendError {
        message: message.to_string(),
        code: "400".to_string(),
    }
}

#[test]
fn provider_rejections_are_recognized_with_the_window_they_name() {
    let cases: &[(&str, Option<u64>)] = &[
        ("prompt is too long: 213462 tokens > 200000 maximum", Some(200_000)),
        (
            "input length and `max_tokens` exceed context limit: 188240 + 21333 > 200000, decrease input length",
            Some(200_000),
        ),
        (
            "This model's maximum context length is 131072 tokens. However, you requested 140000 tokens (12000 in the messages, 128000 in the completion).",
            Some(131_072),
        ),
        (
            "Requested token count exceeds the model's maximum context length of 131,072 tokens",
            Some(131_072),
        ),
        ("Input length (265330) exceeds model's maximum context length (262144).", Some(262_144)),
        (
            "Prompt contains 40000 tokens, too large for model with 32768 maximum context length",
            Some(32_768),
        ),
        (
            "The input token count (1196265) exceeds the maximum number of tokens allowed (1048575).",
            Some(1_048_575),
        ),
        (
            "This model's maximum prompt length is 131072 but the request contains 537812 tokens",
            Some(131_072),
        ),
        (
            "The input (9000 tokens) is longer than the model's context length (8192 tokens).",
            Some(8_192),
        ),
        ("prompt token count of 70000 exceeds the limit of 64000", Some(64_000)),
        (
            "the request exceeds the available context size, try increasing it {\"n_ctx\":4096}",
            Some(4_096),
        ),
        ("Your input exceeds the context window of this model.", None),
        ("Please reduce the length of the messages or completion.", None),
    ];
    for (message, window) in cases {
        let error = backend(message);
        assert!(is_context_overflow(&error), "not recognized: {message}");
        assert_eq!(reported_window(&error), *window, "window of: {message}");
    }
}

#[test]
fn a_provider_code_alone_is_enough() {
    assert!(is_context_overflow(&ExecutionError::BackendError {
        message: "bad request".to_string(),
        code: "context_length_exceeded".to_string(),
    }));
}

#[test]
fn other_failures_are_not_overflows() {
    for message in [
        "Rate limit reached: too many tokens, maximum context length is irrelevant",
        "Request too large on tokens per minute (TPM): Limit 6000, Requested 12000, please reduce the length of the messages",
        "max_tokens: 128000 > 64000, which is the maximum allowed number of output tokens for this model",
        "invalid api key",
    ] {
        assert!(!is_context_overflow(&backend(message)), "matched: {message}");
    }
    assert!(!is_context_overflow(&ExecutionError::RateLimited {
        retry_after: None
    }));
    assert!(!is_context_overflow(&ExecutionError::Cancelled));
}
