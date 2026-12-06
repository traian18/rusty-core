//! The arguments of `trace_start` and `trace`.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StartMode {
    /// Start the program under the tracer (its startup is traced too).
    #[default]
    Spawn,
    /// Trace a process that is already running (pid or process name).
    Attach,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TraceStartInput {
    #[serde(default)]
    pub mode: StartMode,
    /// spawn: the program (a path, relative to cwd, or a command on PATH).
    pub program: Option<String>,
    /// spawn: its arguments.
    pub args: Option<Vec<String>>,
    /// spawn: the working folder, relative to the workspace (default: the workspace).
    pub cwd: Option<String>,
    /// attach: the process id.
    pub pid: Option<u32>,
    /// attach: the process name, instead of pid.
    pub process: Option<String>,
    /// Functions to trace: `open`, `SSL_*`, `libssl.dylib!SSL_write`, `libfoo.so!` (all of a module).
    pub functions: Option<Vec<String>>,
    /// Functions to leave out, same syntax; applied after the includes.
    pub exclude: Option<Vec<String>>,
    /// Whole modules to trace (`libcommonCrypto*`). Can be very many functions.
    pub modules: Option<Vec<String>>,
    /// Objective-C methods: `-[NSURLSession dataTaskWithRequest:]`, `+[NSUserDefaults standardUserDefaults]`.
    pub objc_methods: Option<Vec<String>>,
    /// Functions without a symbol, by `module!0xoffset` (an address from the binary tool, minus the image base).
    pub offsets: Option<Vec<String>>,
    /// Name the module on each line (default true).
    pub decorate: Option<bool>,
    /// How long to wait for the program to end before answering (default 10, at most 300).
    pub wait_seconds: Option<f64>,
    /// spawn: extra environment variables.
    pub env: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    /// The state, the call count and the new output.
    Status,
    /// Wait for the program to end (at most wait_seconds), then report.
    Wait,
    /// The new output only (with filter).
    Output,
    /// End the trace.
    Stop,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TraceInput {
    pub op: Op,
    /// wait: at most this long (default 10, at most 300).
    pub wait_seconds: Option<f64>,
    /// output: keep lines containing this (any case).
    pub filter: Option<String>,
    /// output: at most this many lines (default 200).
    pub limit: Option<usize>,
}

pub fn wait_seconds(value: Option<f64>, default: f64) -> f64 {
    value
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(default)
        .min(300.0)
}
