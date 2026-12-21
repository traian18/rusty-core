//! What a model sees of `agent_wait`, and putting it in a session's registry.
//!
//! The registry only carries the descriptor: the runner intercepts calls by
//! name before any lookup, so the executor registered here never runs.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::json;

use rusty_tool_api::{
    CancellationToken, ToolDescriptor, ToolError, ToolExecutor, ToolId, ToolInput, ToolRegistry,
    ToolResult,
};

use super::AGENT_WAIT_TOOL_NAME;

const DESCRIPTION: &str = "Wait for something outside this conversation to finish, such as a CI or GitHub Actions run, a deploy, a release or someone's review, instead of ending your turn while it is still in progress. \
Two ways to wait: \
(1) `seconds` alone waits that long (up to 1800), then you check on it yourself and wait again if needed. \
(2) With `check`, the command is run every `seconds` (default 60, at least 10) and the wait ends as soon as `check.until` holds, or after `max_seconds` (default 1800, up to 3600). A long wait then costs one call: prefer it whenever a command can tell whether the thing is done, e.g. program `gh`, args [\"run\", \"list\", \"--commit\", \"<sha>\", \"--json\", \"status\", \"-q\", \".[0].status\"], until {\"output_not_matches\": \"queued|in_progress|waiting|pending|^$\"}. \
The check runs through the session's command tool under the same approval as any command (asked once for the whole wait); give program and args separately, never a shell line. \
`until` takes one of `output_matches` or `output_not_matches` (a regular expression on the output, trailing whitespace removed) or `exit_code`; without `until` the wait ends when the output changes. \
The wait ends early when the user sends a message or asks you to check now; the result says why it ended and shows the last check's output. \
For a background job of your own (one you started with background: true), use job_output with wait_seconds instead. A run can wait two hours in all.";

/// The tool's descriptor, in the shape registries store.
pub fn wait_tool_descriptor() -> ToolDescriptor {
    ToolDescriptor {
        id: ToolId::new(AGENT_WAIT_TOOL_NAME),
        name: AGENT_WAIT_TOOL_NAME.to_owned(),
        description: DESCRIPTION.to_owned(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "reason": {
                    "type": "string",
                    "description": "What you are waiting for, in a few words; the user sees it, e.g. \"GitHub Actions run #70 is still in progress\"."
                },
                "seconds": {
                    "type": "number",
                    "description": "Without check: how long to wait (up to 1800). With check: how often to run it (default 60, 10 to 600)."
                },
                "check": {
                    "type": "object",
                    "description": "A command that tells whether the thing is done, run every `seconds` until `until` holds.",
                    "properties": {
                        "program": { "type": "string", "description": "The program to run, such as `gh`." },
                        "args": { "type": "array", "items": { "type": "string" }, "description": "Its arguments, one per item." },
                        "cwd": { "type": "string", "description": "The folder to run it in; the workspace root when omitted." },
                        "until": {
                            "type": "object",
                            "description": "When to stop waiting; give one field. Omitted: when the output changes.",
                            "properties": {
                                "output_matches": { "type": "string", "description": "Stop when the output matches this regular expression." },
                                "output_not_matches": { "type": "string", "description": "Stop when the output no longer matches this regular expression." },
                                "exit_code": { "type": "integer", "description": "Stop when the command exits with this code." }
                            },
                            "additionalProperties": false
                        }
                    },
                    "required": ["program"],
                    "additionalProperties": false
                },
                "max_seconds": {
                    "type": "number",
                    "description": "With check: the longest to wait (default 1800, up to 3600)."
                }
            },
            "required": ["reason"],
            "additionalProperties": false
        }),
    }
}

/// Adds `agent_wait` to `registry` unless it is already there; the
/// descriptor when it was added.
pub fn register(registry: &dyn ToolRegistry) -> Option<ToolDescriptor> {
    if registry.get_executor(AGENT_WAIT_TOOL_NAME).is_some() {
        return None;
    }
    let executor = Arc::new(DescriptorOnly);
    let descriptor = executor.descriptor();
    registry.register(executor).ok().map(|()| descriptor)
}

/// Carries the descriptor; the runner handles every call before this is reached.
struct DescriptorOnly;

#[async_trait]
impl ToolExecutor for DescriptorOnly {
    fn descriptor(&self) -> ToolDescriptor {
        wait_tool_descriptor()
    }

    async fn execute(
        &self,
        _input: ToolInput,
        _cancel: CancellationToken,
    ) -> Result<ToolResult, ToolError> {
        tracing::error!(
            "agent_wait reached its registry executor; the runner should have handled the call"
        );
        Err(ToolError::Internal)
    }
}
