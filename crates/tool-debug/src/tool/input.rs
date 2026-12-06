//! The arguments of `debug_start` and `debug`: flat objects, as the
//! investigation tool's are, so every provider accepts the schema.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::adapter::AdapterKind;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StartMode {
    #[default]
    Launch,
    Attach,
}

/// A breakpoint or logpoint in a source file.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct PointInput {
    /// Path of the source file, relative to the workspace or absolute.
    pub file: String,
    /// 1-based line.
    pub line: u32,
    /// Logpoints only: the message printed when the line runs, with {expression} parts evaluated, e.g. "user={user.id} status={status}".
    #[serde(default)]
    pub message: Option<String>,
    /// Only when this expression is true.
    #[serde(default)]
    pub condition: Option<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct StartInput {
    /// launch (start the program under the debugger; default) or attach (to a running process by pid).
    #[serde(default)]
    pub mode: StartMode,
    /// lldb (native code and binaries), debugpy (Python) or delve (Go). Inferred from the program when omitted.
    #[serde(default)]
    pub adapter: Option<AdapterKind>,
    /// launch: the executable, script or Go package to run (relative to cwd, absolute, or a command on PATH).
    #[serde(default)]
    pub program: Option<String>,
    /// launch with debugpy: run `python -m <module>` instead of a script.
    #[serde(default)]
    pub module: Option<String>,
    /// launch: the program's arguments.
    #[serde(default)]
    pub args: Option<Vec<String>>,
    /// Working directory, relative to the workspace. Defaults to the workspace root.
    #[serde(default)]
    pub cwd: Option<String>,
    /// launch: extra environment variables (e.g. {"RUST_LOG": "debug"}).
    #[serde(default)]
    pub env: Option<BTreeMap<String, String>>,
    /// attach: the process id.
    #[serde(default)]
    pub pid: Option<u32>,
    /// launch: stop before the first line runs.
    #[serde(default)]
    pub stop_on_entry: Option<bool>,
    /// Logpoints set before the program starts: they print and do not stop.
    #[serde(default)]
    pub logpoints: Option<Vec<PointInput>>,
    /// Breakpoints set before the program starts.
    #[serde(default)]
    pub breakpoints: Option<Vec<PointInput>>,
    /// Function names to stop in (e.g. "connect", "parse_config", "MyClass::save"); works on binaries without source.
    #[serde(default)]
    pub function_breakpoints: Option<Vec<String>>,
    /// How long to wait for a stop or the end before answering (default 5, at most 300).
    #[serde(default)]
    pub wait_seconds: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    /// Where the program is and its unread output.
    Status,
    /// Add a logpoint (file, line, message): prints and does not stop.
    Logpoint,
    /// Add a breakpoint (file, line, condition).
    Breakpoint,
    /// Stop in a function by name (name), with or without source.
    FunctionBreakpoint,
    /// Stop at an instruction address (address); for binaries.
    InstructionBreakpoint,
    /// Remove the points of file (or only the one on line), or all function / instruction breakpoints (target).
    Clear,
    /// Resume and wait for the next stop or the end.
    Continue,
    /// Step (step: over | into | out | instruction) and wait.
    Step,
    /// Interrupt the running program.
    Pause,
    /// Wait for a stop or the end (wait_seconds), returning the output meanwhile.
    Wait,
    /// The stopped thread's stack (levels).
    Stack,
    /// Variables of a frame (frame), or of a variable (reference).
    Variables,
    /// Evaluate expression in a frame.
    Evaluate,
    /// Instructions at address (default: where frame 0 is), count and offset in instructions.
    Disassemble,
    /// count bytes at address, as a hex dump.
    Memory,
    /// Unread output, optionally only lines containing filter.
    Output,
    /// End the session (a launched program is stopped).
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Over,
    Into,
    Out,
    Instruction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClearTarget {
    Source,
    Functions,
    Instructions,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct DebugInput {
    pub op: Op,
    /// logpoint, breakpoint, clear: the source file (relative to the workspace or absolute).
    #[serde(default)]
    pub file: Option<String>,
    /// logpoint, breakpoint, clear: the 1-based line.
    #[serde(default)]
    pub line: Option<u32>,
    /// logpoint: what to print, with {expression} parts evaluated.
    #[serde(default)]
    pub message: Option<String>,
    /// logpoint, breakpoints: only when this expression is true.
    #[serde(default)]
    pub condition: Option<String>,
    /// function_breakpoint: the function name.
    #[serde(default)]
    pub name: Option<String>,
    /// instruction_breakpoint, disassemble, memory: an address like 0x100003f2c.
    #[serde(default)]
    pub address: Option<String>,
    /// clear: source (default), functions or instructions.
    #[serde(default)]
    pub target: Option<ClearTarget>,
    /// step: over (default), into, out or instruction.
    #[serde(default)]
    pub step: Option<StepKind>,
    /// continue, step, wait: how long to wait (default 10, at most 300).
    #[serde(default)]
    pub wait_seconds: Option<f64>,
    /// variables, evaluate: the frame index from stack (0 = innermost, default).
    #[serde(default)]
    pub frame: Option<usize>,
    /// variables: expand this variable (a reference from a previous answer).
    #[serde(default)]
    pub reference: Option<i64>,
    /// evaluate: the expression, in the target's language (or an lldb command for lldb).
    #[serde(default)]
    pub expression: Option<String>,
    /// stack: frames (default 20); disassemble: instructions (default 30); memory: bytes (default 256).
    #[serde(default)]
    pub count: Option<i64>,
    /// disassemble: instructions before (negative) or after the address; memory: bytes after it.
    #[serde(default)]
    pub offset: Option<i64>,
    /// output: only lines containing this text.
    #[serde(default)]
    pub filter: Option<String>,
}

/// How long to wait, from the argument, within bounds.
pub fn wait_seconds(value: Option<f64>, default: f64) -> f64 {
    value
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(default)
        .min(300.0)
}
