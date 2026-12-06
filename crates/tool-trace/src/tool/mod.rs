//! `trace_start` runs a program (or attaches to a process) under
//! frida-trace; `trace` reads and ends the trace. The two share one trace
//! slot and the session's [`LiveTarget`], so the debugger and the tracer
//! never run the target at the same time.

mod input;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use rusty_tool_api::{
    CancellationToken, LiveTarget, ToolDescriptor, ToolError, ToolExecutor, ToolId, ToolInput,
    ToolResult,
};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::frida::{self, Plan, Target};
use crate::session::{State, TraceSession};
pub use input::{Op, StartMode, TraceInput, TraceStartInput};

pub const TRACE_START_TOOL: &str = "trace_start";
pub const TRACE_TOOL: &str = "trace";
const MAX_LINES: usize = 200;
const MAX_LINE_CHARS: usize = 300;

type Slot = Arc<Mutex<Option<TraceSession>>>;

pub struct TraceStartTool {
    workspace: PathBuf,
    slot: Slot,
    live: LiveTarget,
    /// The frida-trace to run; found on first use unless set (tests).
    frida: Option<PathBuf>,
}

pub struct TraceTool {
    slot: Slot,
    live: LiveTarget,
}

/// The two tools, sharing `live` with the session's other tracers.
pub fn trace_tools(workspace: impl Into<PathBuf>, live: LiveTarget) -> (TraceStartTool, TraceTool) {
    let slot: Slot = Arc::default();
    (
        TraceStartTool {
            workspace: workspace.into(),
            slot: slot.clone(),
            live: live.clone(),
            frida: None,
        },
        TraceTool { slot, live },
    )
}

impl TraceStartTool {
    /// Runs this executable instead of the installed frida-trace.
    pub fn with_frida(mut self, frida: impl Into<PathBuf>) -> Self {
        self.frida = Some(frida.into());
        self
    }

    fn plan(&self, input: &TraceStartInput) -> Result<(Plan, PathBuf), String> {
        let cwd = match input.cwd.as_deref().filter(|c| !c.trim().is_empty()) {
            Some(cwd) => self
                .workspace
                .join(cwd)
                .canonicalize()
                .map_err(|e| format!("cwd {cwd}: {e}"))?,
            None => self.workspace.clone(),
        };
        let target = match input.mode {
            StartMode::Spawn => {
                let program = input
                    .program
                    .as_deref()
                    .filter(|p| !p.trim().is_empty())
                    .ok_or("spawn needs program")?;
                Target::Spawn {
                    program: program_path(&cwd, program)?,
                    args: input.args.clone().unwrap_or_default(),
                }
            }
            StartMode::Attach => match (input.pid, input.process.as_deref()) {
                (Some(pid), _) => Target::Pid(pid),
                (None, Some(name)) if !name.trim().is_empty() => Target::Name(name.to_string()),
                _ => return Err("attach needs pid or process".into()),
            },
        };
        let plan = Plan {
            target,
            functions: input.functions.clone().unwrap_or_default(),
            exclude: input.exclude.clone().unwrap_or_default(),
            modules: input.modules.clone().unwrap_or_default(),
            objc_methods: input.objc_methods.clone().unwrap_or_default(),
            offsets: input.offsets.clone().unwrap_or_default(),
            decorate: input.decorate.unwrap_or(true),
        };
        if plan.is_empty() {
            return Err("name what to trace: functions, objc_methods, modules or offsets".into());
        }
        Ok((plan, cwd))
    }
}

/// `program` relative to `cwd`, or a bare command found on PATH.
fn program_path(cwd: &Path, program: &str) -> Result<String, String> {
    let path = Path::new(program);
    if path.is_absolute() {
        return Ok(program.to_string());
    }
    let local = cwd.join(path);
    if local.is_file() {
        return Ok(local.display().to_string());
    }
    if !program.contains('/') {
        if let Some(found) = std::env::var_os("PATH").and_then(|p| {
            std::env::split_paths(&p)
                .map(|d| d.join(program))
                .find(|c| c.is_file())
        }) {
            return Ok(found.display().to_string());
        }
    }
    Err(format!(
        "program {program} not found (relative to {})",
        cwd.display()
    ))
}

fn wait_timeout(arguments: &Value, default: Duration, base: f64) -> Option<Duration> {
    let wait = input::wait_seconds(arguments["wait_seconds"].as_f64(), base);
    Some(default.max(Duration::from_secs_f64(wait + 30.0)))
}

#[async_trait]
impl ToolExecutor for TraceStartTool {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor {
            id: ToolId::new(TRACE_START_TOOL),
            name: TRACE_START_TOOL.to_string(),
            description: "Trace function calls in a running program with frida-trace, without a \
                 debugger stopping it: spawn a program or attach to a process, and name the \
                 functions (open, SSL_*, libssl.dylib!SSL_write), Objective-C methods or modules \
                 to trace. Each call prints a line (nested calls indented). Works on binaries \
                 without source. Answers when the program ends or after wait_seconds; then use the \
                 trace tool. One program runs under a tracer at a time."
                .to_string(),
            input_schema: serde_json::to_value(schemars::schema_for!(TraceStartInput))
                .unwrap_or(json!({})),
        }
    }

    fn call_timeout(&self, arguments: &Value, default: Duration) -> Option<Duration> {
        wait_timeout(arguments, default, 10.0)
    }

    async fn execute(
        &self,
        input: ToolInput,
        cancel: CancellationToken,
    ) -> Result<ToolResult, ToolError> {
        let input: TraceStartInput = match input.parse() {
            Ok(input) => input,
            Err(e) => return Ok(refused(TRACE_START_TOOL, format!("Invalid arguments: {e}"))),
        };
        let mut slot = self.slot.lock().await;
        if let Some(holder) = self.live.holder() {
            return Ok(refused(TRACE_START_TOOL, format!(
                "The target is live ({holder}): stop that first. One program runs under a tracer at a time."
            )));
        }
        if let Some(mut old) = slot.take() {
            old.stop("replaced").await;
        }
        let frida = match self.frida.clone().map(Ok).unwrap_or_else(frida::locate) {
            Ok(frida) => frida,
            Err(reason) => return Ok(refused(TRACE_START_TOOL, reason)),
        };
        let (plan, cwd) = match self.plan(&input) {
            Ok(plan) => plan,
            Err(reason) => return Ok(refused(TRACE_START_TOOL, reason)),
        };
        let target = plan.target.describe();
        let mut session = match TraceSession::start(
            &frida,
            &plan.arguments(),
            &cwd,
            &input.env.clone().unwrap_or_default(),
            target,
        ) {
            Ok(session) => session,
            Err(reason) => return Ok(refused(TRACE_START_TOOL, reason)),
        };
        let shared = session.shared.clone();
        let _ = self
            .live
            .claim(format!("tracing {}", session.target), move || {
                !shared.is_over()
            });
        let seconds = input::wait_seconds(input.wait_seconds, 10.0);
        let answer = wait(&mut session, seconds, &cancel).await;
        *slot = Some(session);
        Ok(ok(TRACE_START_TOOL, answer))
    }
}

#[async_trait]
impl ToolExecutor for TraceTool {
    fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor {
            id: ToolId::new(TRACE_TOOL),
            name: TRACE_TOOL.to_string(),
            description: "Read or end the trace trace_start began: status (state, call count, new \
                 lines), wait (for the program to end), output (new lines, with filter), stop."
                .to_string(),
            input_schema: serde_json::to_value(schemars::schema_for!(TraceInput))
                .unwrap_or(json!({})),
        }
    }

    fn call_timeout(&self, arguments: &Value, default: Duration) -> Option<Duration> {
        wait_timeout(arguments, default, 10.0)
    }

    async fn execute(
        &self,
        input: ToolInput,
        cancel: CancellationToken,
    ) -> Result<ToolResult, ToolError> {
        let input: TraceInput = match input.parse() {
            Ok(input) => input,
            Err(e) => return Ok(refused(TRACE_TOOL, format!("Invalid arguments: {e}"))),
        };
        let mut slot = self.slot.lock().await;
        let Some(session) = slot.as_mut() else {
            return Ok(refused(
                TRACE_TOOL,
                "No trace: start one with trace_start.".into(),
            ));
        };
        let answer = match input.op {
            Op::Stop => {
                session.stop("stopped").await;
                self.live.release();
                let mut answer = report(session, MAX_LINES, None);
                slot.take();
                answer["note"] = json!(
                    "A program frida-trace spawned may keep running after the trace ends; check with ps if it matters."
                );
                answer
            }
            Op::Status => report(session, MAX_LINES, None),
            Op::Output => report(
                session,
                input.limit.unwrap_or(MAX_LINES).clamp(1, 1000),
                input.filter.as_deref(),
            ),
            Op::Wait => {
                wait(
                    session,
                    input::wait_seconds(input.wait_seconds, 10.0),
                    &cancel,
                )
                .await
            }
        };
        Ok(ok(TRACE_TOOL, answer))
    }
}

/// Waits for the program to end (or `seconds`), interrupts a frida-trace
/// whose program has ended, and reports.
async fn wait(session: &mut TraceSession, seconds: f64, cancel: &CancellationToken) -> Value {
    let shared = session.shared.clone();
    tokio::select! {
        () = shared.wait_until(Duration::from_secs_f64(seconds), |state| matches!(state, State::Ended { .. })) => {}
        () = cancel.cancelled() => {}
    }
    session.poll_exit();
    if shared.is_over() {
        // frida-trace waits for Ctrl-C after the program ends: give it one.
        let reason = match shared.state() {
            State::Ended { reason } => reason,
            _ => "ended".to_string(),
        };
        session.stop(&reason).await;
    }
    report(session, MAX_LINES, None)
}

fn report(session: &TraceSession, max: usize, filter: Option<&str>) -> Value {
    let shared = &session.shared;
    let output = shared.take(max, filter);
    let lines: Vec<String> = output.lines.iter().map(|l| cut(l)).collect();
    let state = shared.state();
    let next = match &state {
        State::Starting => "Still starting (generating handlers): trace op wait.",
        State::Tracing => "Tracing: drive the program (a request, a click), then trace op wait or output; stop when done.",
        State::Ended { .. } if shared.calls() == 0 => {
            "No calls were traced: check the function names (binary op imports lists them) or trace a module."
        }
        State::Ended { .. } => "Ended. Record what the calls show as trace evidence.",
    };
    let mut answer = json!({
        "target": session.target,
        "state": state,
        "calls": shared.calls(),
        "handlers": shared.handlers(),
        "output": { "lines": lines },
        "next": next,
    });
    if let Some(started) = shared.started() {
        answer["started"] = json!(started);
    }
    if output.more > 0 {
        answer["output"]["more"] = json!(output.more);
    }
    if output.dropped > 0 {
        answer["output"]["dropped"] = json!(output.dropped);
    }
    answer
}

fn cut(line: &str) -> String {
    if line.chars().count() <= MAX_LINE_CHARS {
        return line.to_string();
    }
    let mut short: String = line.chars().take(MAX_LINE_CHARS).collect();
    short.push('…');
    short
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
