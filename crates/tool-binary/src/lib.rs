//! Static analysis of executables for an agent: the `binary` tool.
//!
//! Reads Mach-O (including universal binaries and app bundles), ELF and PE
//! in-process with goblin: format, sections, libraries, imports, exports,
//! symbols, strings, and hints about language and protections. Disassembly
//! goes through `llvm-objdump` (or GNU objdump), annotated here with the
//! names and strings each instruction reaches; cross-references are found
//! the same way. Decompiling uses Ghidra headless when it is installed.

pub mod decompile;
pub mod disasm;
pub mod hex;
pub mod hints;
pub mod image;
pub mod load;
pub mod parse;
pub mod signature;
pub mod strings;
pub mod tool;

pub use tool::{BinaryInput, BinaryTool, Op, BINARY_TOOL};
