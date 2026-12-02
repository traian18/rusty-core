//! The supervisor's review request and the advice read from its reply.

use rusty_protocol::backend::{ExecutionEvent, ExecutionRequest};
use rusty_protocol::commands::{Advice, AdviceVerdict};
use rusty_protocol::usage::UsageRecord;
use serde_json::Value;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::traits::ExecutionBackend;

/// The longest message kept from the advice.
const MAX_MESSAGE_CHARS: usize = 2_000;

/// Sends the review request and reads the advice from the reply.
pub(crate) async fn ask(
    backend: &dyn ExecutionBackend,
    request: ExecutionRequest,
    cancel: CancellationToken,
) -> (Advice, Option<UsageRecord>) {
    let (sink, mut events) = broadcast::channel(4096);
    let usage = match backend.execute(request, sink, cancel).await {
        Ok(result) => UsageRecord {
            model_usage: result.usage,
            cost: result.cost,
            tool_usage: None,
        },
        Err(error) => {
            return (
                error_advice(format!("the review request failed: {error:?}")),
                None,
            )
        }
    };
    let mut reply = String::new();
    loop {
        match events.try_recv() {
            Ok(ExecutionEvent::TextDelta { delta, .. }) => reply.push_str(&delta),
            Ok(_) => {}
            Err(broadcast::error::TryRecvError::Lagged(_)) => {
                return (
                    error_advice("the review reply was too long to read".into()),
                    Some(usage),
                )
            }
            Err(_) => break,
        }
    }
    (parse_advice(&reply), Some(usage))
}

fn error_advice(message: String) -> Advice {
    Advice {
        verdict: AdviceVerdict::Error,
        message,
    }
}

/// The advice in a reply: its JSON object (bare, fenced, or among other
/// text), with a known verdict.
pub(crate) fn parse_advice(reply: &str) -> Advice {
    let object = match (reply.find('{'), reply.rfind('}')) {
        (Some(start), Some(end)) if start < end => &reply[start..=end],
        _ => return error_advice("the review reply had no JSON object".into()),
    };
    let Ok(value) = serde_json::from_str::<Value>(object) else {
        return error_advice("the review reply was not valid JSON".into());
    };
    let verdict = match value["verdict"].as_str().map(str::trim) {
        Some("on_track") => AdviceVerdict::OnTrack,
        Some("steer") => AdviceVerdict::Steer,
        Some("replan") => AdviceVerdict::Replan,
        Some("blocked") => AdviceVerdict::Blocked,
        Some("decide") => AdviceVerdict::Decide,
        other => return error_advice(format!("the review gave an unknown verdict: {other:?}")),
    };
    Advice {
        verdict,
        message: value["message"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .chars()
            .take(MAX_MESSAGE_CHARS)
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advice_is_read_bare_fenced_or_among_text() {
        let bare = parse_advice(r#"{"verdict":"steer","message":" Edit src/a.rs now. "}"#);
        assert_eq!(bare.verdict, AdviceVerdict::Steer);
        assert_eq!(bare.message, "Edit src/a.rs now.");
        let fenced = parse_advice("```json\n{\"verdict\": \"on_track\", \"message\": \"\"}\n```");
        let decided = parse_advice(r#"{"verdict":"decide","message":"Use snake_case."}"#);
        assert_eq!(decided.verdict, AdviceVerdict::Decide);
        assert_eq!(fenced.verdict, AdviceVerdict::OnTrack);
        let chatty = parse_advice(
            "Looking at it: {\"verdict\": \"blocked\", \"message\": \"needs the API key\"} done",
        );
        assert_eq!(chatty.verdict, AdviceVerdict::Blocked);
    }

    #[test]
    fn unreadable_advice_is_an_error() {
        assert_eq!(parse_advice("no idea").verdict, AdviceVerdict::Error);
        assert_eq!(parse_advice("{oops}").verdict, AdviceVerdict::Error);
        assert_eq!(
            parse_advice(r#"{"verdict":"maybe"}"#).verdict,
            AdviceVerdict::Error
        );
    }
}
