//! The `binary` tool's arguments: one flat object, `op` says which matter.

use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    /// Format, architecture, libraries, counts, protections, likely language. Start here.
    Info,
    Sections,
    /// Defined functions and data with their addresses.
    Symbols,
    /// Functions it calls in other libraries.
    Imports,
    /// What it offers other code.
    Exports,
    /// Printable text in its data, with addresses.
    Strings,
    /// Annotated instructions of a function or from an address.
    Disassemble,
    /// The instructions that reach an address, name or string.
    Xrefs,
    /// C-like pseudocode of a function (needs Ghidra).
    Decompile,
    /// macOS: who signed it, hardened runtime, entitlements.
    Signature,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct BinaryInput {
    pub op: Op,
    /// The binary: workspace-relative or absolute (`~/` works), or an .app or
    /// .framework bundle (its main executable). Optional after the first
    /// call: the last binary is used again.
    pub path: Option<String>,
    /// A universal binary's architecture (arm64, x86_64). Default: this machine's.
    pub arch: Option<String>,
    /// symbols, imports, exports, strings: keep entries containing this (any case).
    pub filter: Option<String>,
    /// strings: a regular expression the text must match.
    pub pattern: Option<String>,
    /// strings: only sections whose name contains this (__cstring, .rodata).
    pub section: Option<String>,
    /// strings: the shortest string to list (default 6).
    pub min_length: Option<usize>,
    /// strings: also UTF-16 text (default: on for PE files).
    pub wide: Option<bool>,
    /// Listings: entries to skip, for the next page.
    pub offset: Option<usize>,
    /// Listings: entries (default 100, max 500). disassemble: instructions
    /// (default 60, max 400). xrefs: hits (default 50).
    pub limit: Option<usize>,
    /// disassemble, xrefs, decompile: an address (0x...).
    pub address: Option<String>,
    /// disassemble, xrefs, decompile: a function, symbol or import (`_main` or `main`).
    pub name: Option<String>,
    /// xrefs: the code that uses this string (its text or a part of it).
    pub string: Option<String>,
}
