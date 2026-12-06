//! The two tools: `debug_start` starts a program under a debugger or
//! attaches to one (a host asks the user first, as for any command), and
//! `debug` works on that one live session. One session at a time per agent
//! session: two programs under a debugger would fight over ports and files.

mod input;
mod ops;
mod paths;
mod report;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rusty_tool_api::{
    CancellationToken, LiveTarget, ToolDescriptor, ToolError, ToolExecutor, ToolId, ToolInput,
    ToolResult,
};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::adapter::{AdapterKind, LaunchSpec};
use crate::session::{DebugSession, NamedPoint, SourcePoint, Start, StartPlan};
pub use input::{DebugInput, Op, StartInput, StartMode};

pub const DEBUG_START_TOOL: &str = "debug_start";
pub const DEBUG_TOOL: &str = "debug";

type Slot = Arc<Mutex<Option<DebugSession>>>;

/// Both tools over one session slot, for `workspace`.
pub fn debug_tools(workspace: impl Into<PathBuf>) -> (DebugStartTool, DebugTool) {
    debug_tools_sharing(workspace, LiveTarget::new())
}

/// The debug tools, holding `live` while a program runs under them, so
/// another tracer sharing it waits its turn.
pub fn debug_tools_sharing(
    workspace: impl Into<PathBuf>,
    live: LiveTarget,
) -> (DebugStartTool, DebugTool) {
    let workspace = workspace.into();
    let slot: Slot = Arc::default();
    (
        DebugStartTool {
            workspace: workspace.clone(),
            slot: slot.clone(),
            live: live.clone(),
        },
        DebugTool {
            workspace,
            slot,
            live,
        },
    )
}

pub struct DebugStartTool {
    workspace: PathBuf,
    slot: Slot,
    live: LiveTarget,
}

pub struct DebugTool {
    workspace: PathBuf,
    slot: Slot,
    live: LiveTarget,
}

/// Extra time for a call that waits (`wait_seconds`) on top of the default.
fn waiting_timeout(arguments: &Value, default: Duration, base: f64) -> Option<Duration> {
    let wait = input::wait_seconds(arguments["wait_seconds"].as_f64(), base);
    Some(default.max(Duration::from_secs_f64(wait + 75.0)))
}

#[async_trait]
impl ToolExecutor for DebugStartTool {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor {
            id: ToolId::new(DEBUG_START_TOOL),
            name: DEBUG_START_TOOL.to_string(),
            description: "Start a program under a debugger (lldb for native code and binaries, \
                 debugpy for Python, delve for Go), or attach to a running process, with \
                 logpoints and breakpoints set before it runs. Logpoints print a message with \
                 {expressions} each time a line runs, without stopping: the cheapest way to see \
                 what a program does. Answers once it stops or ends, or after wait_seconds. One \
                 session at a time; then use the debug tool."
                .to_string(),
            input_schema: schema::<StartInput>(),
        }
    }

    fn call_timeout(&self, arguments: &Value, default: Duration) -> Option<Duration> {
        waiting_timeout(arguments, default, 5.0)
    }

    async fn execute(
        &self,
        input: ToolInput,
        cancel: CancellationToken,
    ) -> Result<ToolResult, ToolError> {
        let input: StartInput = match input.parse() {
            Ok(input) => input,
            Err(e) => return Ok(refused(DEBUG_START_TOOL, format!("Invalid arguments: {e}"))),
        };
        let mut slot = self.slot.lock().await;
        if let Some(live) = slot.as_ref() {
            if !live.state.run_state().is_over() {
                return Ok(refused(
                    DEBUG_START_TOOL,
                    format!(
                    "A debug session is live ({}): stop it first (debug op stop). One program runs \
                     under the debugger at a time.",
                    live.target
                ),
                ));
            }
        }
        if let Some(old) = slot.take() {
            old.stop().await;
        }
        if let Some(holder) = self.live.holder() {
            return Ok(refused(
                DEBUG_START_TOOL,
                format!(
                "The target is live under another tool ({holder}): stop that first. One program \
                 runs under a tracer at a time."
            ),
            ));
        }
        let plan = match self.plan(&input) {
            Ok(plan) => plan,
            Err(reason) => return Ok(refused(DEBUG_START_TOOL, reason)),
        };
        let (mut session, points) = match DebugSession::start(plan).await {
            Ok(started) => started,
            Err(reason) => {
                return Ok(refused(
                    DEBUG_START_TOOL,
                    format!("Could not start: {reason}"),
                ))
            }
        };
        let seconds = input::wait_seconds(input.wait_seconds, 5.0);
        let mut answer = match ops::wait(&mut session, seconds, &cancel).await {
            Ok(answer) => answer,
            Err(reason) => return Ok(refused(DEBUG_START_TOOL, reason)),
        };
        if !points.is_empty() {
            answer["points"] = json!(points);
        }
        let state = session.state.clone();
        let _ = self
            .live
            .claim(format!("debugging {}", session.target), move || {
                !state.run_state().is_over()
            });
        *slot = Some(session);
        Ok(ok(DEBUG_START_TOOL, answer))
    }
}

impl DebugStartTool {
    fn plan(&self, input: &StartInput) -> Result<StartPlan, String> {
        let cwd = paths::directory(&self.workspace, input.cwd.as_deref())?;
        let (start, adapter) = match input.mode {
            StartMode::Attach => {
                let pid = input.pid.ok_or("attach needs the pid")?;
                (
                    Start::Attach { pid },
                    input.adapter.unwrap_or(AdapterKind::Lldb),
                )
            }
            StartMode::Launch => {
                let module = input.module.clone().filter(|m| !m.trim().is_empty());
                let adapter = match (input.adapter, &input.program, &module) {
                    (Some(adapter), _, _) => adapter,
                    (None, _, Some(_)) => AdapterKind::Debugpy,
                    (None, Some(program), None) => AdapterKind::infer(program, false),
                    (None, None, None) => {
                        return Err("launch needs a program (or a Python module)".into())
                    }
                };
                let program = match (&input.program, &module) {
                    (Some(program), _) => paths::program_path(&cwd, program)?,
                    (None, Some(_)) => String::new(),
                    (None, None) => return Err("launch needs a program".into()),
                };
                let spec = LaunchSpec {
                    program,
                    module,
                    args: input.args.clone().unwrap_or_default(),
                    cwd: cwd.clone(),
                    env: input.env.clone().unwrap_or_default(),
                    stop_on_entry: input.stop_on_entry.unwrap_or(false),
                };
                (Start::Launch(spec), adapter)
            }
        };
        let mut source_points = Vec::new();
        for point in input.logpoints.iter().flatten() {
            let message = point
                .message
                .clone()
                .ok_or("every logpoint needs a message")?;
            let file = paths::source_path(&self.workspace, &point.file)?;
            source_points.push((
                file,
                SourcePoint {
                    line: point.line,
                    condition: point.condition.clone(),
                    log_message: Some(message),
                },
            ));
        }
        for point in input.breakpoints.iter().flatten() {
            let file = paths::source_path(&self.workspace, &point.file)?;
            source_points.push((
                file,
                SourcePoint {
                    line: point.line,
                    condition: point.condition.clone(),
                    log_message: None,
                },
            ));
        }
        let function_points = input
            .function_breakpoints
            .iter()
            .flatten()
            .map(|name| NamedPoint {
                target: name.clone(),
                condition: None,
            })
            .collect();
        Ok(StartPlan {
            start,
            adapter,
            cwd,
            source_points,
            function_points,
        })
    }
}

#[async_trait]
impl ToolExecutor for DebugTool {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor {
            id: ToolId::new(DEBUG_TOOL),
            name: DEBUG_TOOL.to_string(),
            description: "Work the live debug session debug_start began: add logpoints and \
                 breakpoints (by line, function name or address), continue, step, pause, wait, \
                 read the stack, variables and output, evaluate expressions, disassemble and \
                 read memory (binaries), stop."
                .to_string(),
            input_schema: schema::<DebugInput>(),
        }
    }

    fn call_timeout(&self, arguments: &Value, default: Duration) -> Option<Duration> {
        waiting_timeout(arguments, default, 10.0)
    }

    async fn execute(
        &self,
        input: ToolInput,
        cancel: CancellationToken,
    ) -> Result<ToolResult, ToolError> {
        let input: DebugInput = match input.parse() {
            Ok(input) => input,
            Err(e) => return Ok(refused(DEBUG_TOOL, format!("Invalid arguments: {e}"))),
        };
        let mut slot = self.slot.lock().await;
        if input.op == Op::Stop {
            return Ok(match slot.take() {
                Some(session) => {
                    let target = session.target.clone();
                    session.stop().await;
                    self.live.release();
                    ok(DEBUG_TOOL, json!({ "stopped": target }))
                }
                None => ok(
                    DEBUG_TOOL,
                    json!({ "stopped": null, "note": "no session was live" }),
                ),
            });
        }
        let Some(session) = slot.as_mut() else {
            return Ok(refused(
                DEBUG_TOOL,
                "No debug session: start one with debug_start.".to_string(),
            ));
        };
        Ok(
            match ops::run(session, &input, &self.workspace, &cancel).await {
                Ok(answer) => ok(DEBUG_TOOL, answer),
                Err(reason) => refused(DEBUG_TOOL, reason),
            },
        )
    }
}

fn schema<T: schemars::JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T)).unwrap_or(json!({}))
}

fn ok(tool: &str, output: Value) -> ToolResult {
    ToolResult {
        call_id: tool.to_string(),
        output,
        is_error: false,
        hints: Vec::new(),
    }
}

fn refused(tool: &str, reason: String) -> ToolResult {
    ToolResult {
        call_id: tool.to_string(),
        output: json!({ "status": "refused", "reason": reason }),
        is_error: true,
        hints: Vec::new(),
    }
}
