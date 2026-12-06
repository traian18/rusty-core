//! Function-call tracing with frida-trace for an agent: the `trace_start`
//! and `trace` tools. A trace prints a line per call to the functions named
//! (C functions, Objective-C methods, whole modules) while the program runs
//! normally, binaries without source included. frida-trace is optional: the
//! tools say how to install it when it is missing.

pub mod frida;
pub mod session;
mod tool;

pub use tool::{
    trace_tools, Op, StartMode, TraceInput, TraceStartInput, TraceStartTool, TraceTool,
    TRACE_START_TOOL, TRACE_TOOL,
};
