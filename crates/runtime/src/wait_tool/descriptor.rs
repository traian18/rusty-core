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

use super::outside::KINDS;
use super::{CheckTool, AGENT_WAIT_TOOL_NAME};

const DESCRIPTION: &str = "Pause until work on another system finishes: a CI or GitHub Actions run, a deployment, a release being published. It stops you until then, so most tasks never need it. \
Call it only when all of these hold: you started or were asked to follow that remote work, you have seen that it is still running, and you can do nothing else useful before it finishes. \
Never use it to pause or pace yourself, to wait for a local command, build, test run, check, dev server or file, for a background job (job_output), a sub-agent (its result comes by itself) or the user (end your turn). Those are refused or waste the user's time: go on with your work. \
`check` is run at once and then every `seconds`; the wait ends as soon as `check.until` holds, or after `max_seconds`. It must ask the other system, e.g. waiting_for \"ci_run\", program `gh`, args [\"run\", \"list\", \"--commit\", \"<sha>\", \"--json\", \"status\", \"-q\", \".[0].status\"], until {\"output_not_matches\": \"queued|in_progress|waiting|pending|^$\"}. Give program and args separately, never a shell line. \
The result says why the wait ended and shows the last check's output.";

/// The tool's descriptor, in the shape registries store.
pub fn wait_tool_descriptor() -> ToolDescriptor {
    ToolDescriptor {
        id: ToolId::new(AGENT_WAIT_TOOL_NAME),
        name: AGENT_WAIT_TOOL_NAME.to_owned(),
        description: DESCRIPTION.to_owned(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "waiting_for": {
                    "type": "string",
                    "enum": KINDS,
                    "description": "The kind of remote work. If none fits, do not call this tool."
                },
                "reason": {
                    "type": "string",
                    "description": "Which run, deployment or release, in a few words; the user sees it, e.g. \"GitHub Actions run #70\"."
                },
                "check": {
                    "type": "object",
                    "description": "The command that asks the other system whether it is done.",
                    "properties": {
                        "program": { "type": "string", "description": "The program to run, such as `gh`." },
                        "args": { "type": "array", "items": { "type": "string" }, "description": "Its arguments, one per item." },
                        "cwd": { "type": "string", "description": "The folder to run it in; the workspace root when omitted." },
                        "until": {
                            "type": "object",
                            "description": "What the check shows once the work is done, whether it succeeded or failed; give exactly one field.",
                            "properties": {
                                "output_matches": { "type": "string", "description": "Stop when the output matches this regular expression." },
                                "output_not_matches": { "type": "string", "description": "Stop when the output no longer matches this regular expression." },
                                "exit_code": { "type": "integer", "description": "Stop when the command exits with this code." }
                            },
                            "additionalProperties": false
                        }
                    },
                    "required": ["program", "until"],
                    "additionalProperties": false
                },
                "seconds": {
                    "type": "number",
                    "description": "How often to run the check (default 60, 10 to 600)."
                },
                "max_seconds": {
                    "type": "number",
                    "description": "The longest to wait (default 1800, up to 3600)."
                }
            },
            "required": ["waiting_for", "reason", "check"],
            "additionalProperties": false
        }),
    }
}

/// Adds `agent_wait` to `registry` when it has a command tool to run checks
/// with and does not have it yet; the descriptor when it was added.
pub fn register(registry: &dyn ToolRegistry) -> Option<ToolDescriptor> {
    let runs_commands = CheckTool::ALL
        .into_iter()
        .any(|tool| registry.get_executor(tool.name()).is_some());
    if !runs_commands || registry.get_executor(AGENT_WAIT_TOOL_NAME).is_some() {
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
