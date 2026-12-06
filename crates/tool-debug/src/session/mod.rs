//! One live debug session: the adapter process, the DAP client, the state
//! its events keep, and the breakpoints set.

mod breakpoints;
mod inspect;
pub mod state;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::process::Child;

use crate::adapter::{self, AdapterKind, LaunchSpec, Located};
use crate::dap::DapClient;
pub use breakpoints::{Breakpoints, NamedPoint, SourcePoint, Verified};
pub use inspect::Frame;
use state::{RunState, Shared};

/// How long an ordinary request may take.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// How long starting the target may take (`launch` answers after setup).
const START_TIMEOUT: Duration = Duration::from_secs(60);

pub enum Start {
    Launch(LaunchSpec),
    Attach { pid: u32 },
}

/// What to start, and the points to set before it runs.
pub struct StartPlan {
    pub start: Start,
    pub adapter: AdapterKind,
    pub cwd: PathBuf,
    pub source_points: Vec<(PathBuf, SourcePoint)>,
    pub function_points: Vec<NamedPoint>,
}

/// How to resume a stopped program.
#[derive(Debug, Clone, Copy)]
pub enum Resume {
    Continue,
    Over,
    Into,
    Out,
    /// One machine instruction (binaries).
    Instruction,
}

pub struct DebugSession {
    client: DapClient,
    _adapter: Child,
    pub kind: AdapterKind,
    capabilities: Value,
    pub state: Arc<Shared>,
    pub breakpoints: Breakpoints,
    /// The stack read at the last stop; valid until the program resumes.
    frames: Vec<Frame>,
    pub target: String,
}

impl DebugSession {
    /// Starts the adapter, sets the initial points and starts (or attaches
    /// to) the target. Returns the session and what the adapter said about
    /// each point.
    pub async fn start(plan: StartPlan) -> Result<(Self, Vec<Verified>), String> {
        let located = adapter::locate(plan.adapter, &plan.cwd).await?;
        Self::start_with(located, plan).await
    }

    /// [`start`](Self::start) with an adapter already located.
    pub async fn start_with(
        located: Located,
        plan: StartPlan,
    ) -> Result<(Self, Vec<Verified>), String> {
        let mut started = adapter::start(&located, &plan.cwd).await?;
        let (client, events) = DapClient::new(started.reader, started.writer);
        let state = Shared::new();
        state::pump(state.clone(), events);
        if let Some(stderr) = started.stderr.take() {
            state::drain_stderr(state.clone(), stderr);
        }
        let target = match &plan.start {
            Start::Launch(spec) => spec.module.clone().unwrap_or_else(|| spec.program.clone()),
            Start::Attach { pid } => format!("process {pid}"),
        };
        let mut session = Self {
            client,
            _adapter: started.child,
            kind: plan.adapter,
            capabilities: Value::Null,
            state,
            breakpoints: Breakpoints::default(),
            frames: Vec::new(),
            target,
        };
        match session.handshake(&located, plan).await {
            Ok(verified) => Ok((session, verified)),
            Err(reason) => Err(explain_failure(&session.state, located.kind, reason)),
        }
    }

    async fn handshake(
        &mut self,
        located: &Located,
        plan: StartPlan,
    ) -> Result<Vec<Verified>, String> {
        self.capabilities = self
            .request("initialize", json!({
                "clientID": "rusty", "clientName": "Rusty", "adapterID": located.kind.as_str(),
                "locale": "en", "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path",
                "supportsVariableType": true, "supportsMemoryReferences": true,
                "supportsRunInTerminalRequest": false, "supportsStartDebuggingRequest": false,
            }))
            .await?;
        let started = match &plan.start {
            Start::Launch(spec) => {
                self.client
                    .send("launch", adapter::launch_arguments(located, spec))
                    .await
            }
            Start::Attach { pid } => {
                self.client
                    .send("attach", adapter::attach_arguments(located.kind, *pid))
                    .await
            }
        }
        .map_err(|e| e.to_string())?;
        if !self.state.wait_initialized(START_TIMEOUT).await {
            // The start request failed before setup, or the adapter gave up.
            return Err(match started.wait(Duration::from_secs(2)).await {
                Err(error) => error.to_string(),
                Ok(_) => "the debug adapter never finished starting".to_string(),
            });
        }
        let mut verified = Vec::new();
        for (file, point) in plan.source_points {
            self.breakpoints.add_source(&file, point);
        }
        for file in self.breakpoints.source_files() {
            verified.extend(self.sync_file(&file).await?);
        }
        for point in plan.function_points {
            self.breakpoints.add_function(point);
        }
        if self.breakpoints.has_functions() {
            verified.extend(self.sync_functions().await?);
        }
        if self.supports("supportsConfigurationDoneRequest") {
            self.request("configurationDone", json!({})).await?;
        }
        started
            .wait(START_TIMEOUT)
            .await
            .map_err(|e| e.to_string())?;
        self.state.mark_started();
        Ok(verified)
    }

    pub fn supports(&self, capability: &str) -> bool {
        self.capabilities[capability].as_bool() == Some(true)
    }

    async fn request(&self, command: &str, arguments: Value) -> Result<Value, String> {
        self.client
            .request(command, arguments, REQUEST_TIMEOUT)
            .await
            .map_err(|e| e.to_string())
    }

    /// Sends every point of `file` to the adapter.
    pub async fn sync_file(&mut self, file: &Path) -> Result<Vec<Verified>, String> {
        let arguments = self.breakpoints.source_arguments(file);
        let response = self.request("setBreakpoints", arguments).await?;
        Ok(self.breakpoints.verified_source(file, &response))
    }

    pub async fn sync_functions(&mut self) -> Result<Vec<Verified>, String> {
        if !self.supports("supportsFunctionBreakpoints") {
            return Err(format!(
                "the {} adapter has no function breakpoints",
                self.kind.as_str()
            ));
        }
        let response = self
            .request(
                "setFunctionBreakpoints",
                self.breakpoints.function_arguments(),
            )
            .await?;
        Ok(self.breakpoints.verified_functions(&response))
    }

    pub async fn sync_instructions(&mut self) -> Result<Vec<Verified>, String> {
        if !self.supports("supportsInstructionBreakpoints") {
            return Err(format!(
                "the {} adapter has no instruction breakpoints",
                self.kind.as_str()
            ));
        }
        let response = self
            .request(
                "setInstructionBreakpoints",
                self.breakpoints.instruction_arguments(),
            )
            .await?;
        Ok(self.breakpoints.verified_instructions(&response))
    }

    /// Whether logpoints work here; without them a logpoint would stop.
    pub fn supports_logpoints(&self) -> bool {
        self.supports("supportsLogPoints")
    }

    /// The thread to act on: the one that stopped, else the first.
    async fn thread(&self) -> Result<i64, String> {
        if let RunState::Stopped {
            thread_id: Some(id),
            ..
        } = self.state.run_state()
        {
            return Ok(id);
        }
        let threads = self.request("threads", json!({})).await?;
        threads["threads"][0]["id"]
            .as_i64()
            .ok_or_else(|| "the program has no threads".to_string())
    }

    pub async fn resume(&mut self, how: Resume) -> Result<(), String> {
        if !self.state.run_state().is_stopped() {
            return Err("the program is not stopped".to_string());
        }
        let thread = self.thread().await?;
        let (command, arguments) = match how {
            Resume::Continue => ("continue", json!({ "threadId": thread })),
            Resume::Over => ("next", json!({ "threadId": thread })),
            Resume::Into => ("stepIn", json!({ "threadId": thread })),
            Resume::Out => ("stepOut", json!({ "threadId": thread })),
            Resume::Instruction => (
                "next",
                json!({ "threadId": thread, "granularity": "instruction" }),
            ),
        };
        self.frames.clear();
        self.state.set_running();
        self.request(command, arguments).await.map(|_| ())
    }

    pub async fn pause(&mut self) -> Result<(), String> {
        if !matches!(self.state.run_state(), RunState::Running) {
            return Err("the program is not running".to_string());
        }
        let thread = self.thread().await?;
        self.request("pause", json!({ "threadId": thread }))
            .await
            .map(|_| ())
    }

    /// Ends the session, stopping a launched program.
    pub async fn stop(self) {
        let _ = self
            .client
            .request(
                "disconnect",
                json!({ "terminateDebuggee": true }),
                Duration::from_secs(3),
            )
            .await;
        // Dropping the session kills the adapter process.
    }
}

/// `reason`, with what the adapter printed before it failed, and a hint when
/// the adapter itself crashed.
fn explain_failure(state: &Shared, kind: AdapterKind, reason: String) -> String {
    let said = state.peek_tail(&["stderr", "important", "adapter"], 400);
    let crashed = said
        .iter()
        .any(|l| l.contains("Stack dump") || l.contains("PLEASE submit a bug report"));
    let mut text = reason;
    if crashed {
        text = format!(
            "the {} debug adapter crashed while loading the program. This happens when the \
             installed debugger is older than the OS (update Xcode or the Command Line Tools, or \
             install a current LLVM). Original error: {text}",
            kind.as_str()
        );
    }
    if !said.is_empty() {
        // The first lines say what happened; a crash's frames follow them.
        let shown: Vec<&str> = said.iter().map(String::as_str).take(4).collect();
        text.push_str(&format!("\nThe adapter said:\n{}", shown.join("\n")));
    }
    text
}
