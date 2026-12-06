//! Debugging through the Debug Adapter Protocol: start a program under a
//! debugger (or attach to one), set logpoints and breakpoints, and read what
//! it does while it runs. Logpoints are the main instrument: they print a
//! message with evaluated expressions each time a line runs, without
//! stopping the program or changing its code.
//!
//! Adapters: `lldb-dap` (native code, and binaries without source through
//! function and instruction breakpoints, disassembly and memory), `debugpy`
//! (Python) and `delve` (Go). See [`adapter`].
//!
//! Two tools share one session slot ([`debug_tools`]): `debug_start`, which
//! a host should gate like a command (it runs a program), and `debug`.

pub mod adapter;
pub mod dap;
pub mod session;
mod tool;

pub use tool::{
    debug_tools, debug_tools_sharing, DebugInput, DebugStartTool, DebugTool, Op, StartInput,
    StartMode, DEBUG_START_TOOL, DEBUG_TOOL,
};
