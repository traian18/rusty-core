//! Cross-references: every instruction in the code that reaches a target
//! (calls an import, loads a string, reads a pointer slot). The whole code
//! is disassembled once per question; no index is kept.

use std::path::Path;
use std::time::Duration;

use rusty_tool_api::CancellationToken;
use serde::Serialize;

use super::annotate::Annotator;
use super::objdump::{self, Line};
use crate::image::Image;

/// Larger code is left to a disassembler with an index (Ghidra).
const MAX_CODE: u64 = 256 << 20;

#[derive(Debug, Serialize)]
pub struct Xref {
    #[serde(serialize_with = "crate::hex::serialize")]
    pub address: u64,
    pub function: String,
    pub instruction: String,
}

#[derive(Debug, Serialize)]
pub struct Xrefs {
    pub found: Vec<Xref>,
    /// Stopped at `limit`: there are more.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
}

/// Pointers in the data that lead to `targets`: an Objective-C selector
/// reference, a `@"..."` CFString, a table entry. Code reaches a string
/// through these, not directly. Each is `(where code would point, what)`.
pub fn pointers_to(image: &Image, targets: &[(u64, u64)]) -> Vec<(u64, String)> {
    let size = (image.bits / 8) as u64;
    let mut found = Vec::new();
    for section in image
        .sections
        .iter()
        .filter(|s| !s.code && s.offset.is_some() && s.file_size >= size)
    {
        if section.file_size > 64 << 20 {
            continue;
        }
        let mut slot = section.address;
        while slot + size <= section.address + section.file_size {
            if let Some(pointer) = image.read_pointer(slot) {
                if targets
                    .iter()
                    .any(|(start, end)| pointer >= *start && pointer < *end)
                {
                    // A CFString's text pointer sits 2 words into its struct;
                    // code points at the struct.
                    let (at, what) = if section.name.contains("cfstring") {
                        (slot - 2 * size, "CFString")
                    } else if section.name.contains("selrefs") {
                        (slot, "selector reference")
                    } else {
                        (slot, "pointer")
                    };
                    found.push((at, format!("{what} in {}", section.label())));
                }
            }
            slot += size;
        }
    }
    found
}

/// Instructions reaching any of `targets` (each `[start, end)`).
pub async fn find(
    image: &Image,
    file: &Path,
    targets: &[(u64, u64)],
    limit: usize,
    cancel: &CancellationToken,
) -> Result<Xrefs, String> {
    let code: u64 = image.code_sections().map(|s| s.size).sum();
    if code > MAX_CODE {
        return Err(format!(
            "{} MiB of code is too much to scan per question; decompile with Ghidra instead",
            code >> 20
        ));
    }
    let tool = objdump::locate().await?;
    let mut found = Vec::new();
    let mut more = false;
    let hit = |address: u64| {
        targets
            .iter()
            .any(|(start, end)| address >= *start && address < *end)
    };
    for section in image.code_sections() {
        let args = objdump::arguments(
            &tool,
            image,
            file,
            section.address,
            section.address + section.size,
        )?;
        let mut annotator = Annotator::new(image);
        objdump::stream(&tool, &args, Duration::from_secs(180), cancel, |line| {
            let Line::Instruction { address, text } = line else {
                if line == Line::Label {
                    annotator.reset();
                }
                return true;
            };
            if image.is_function_start(address) {
                annotator.reset();
            }
            let annotated = annotator.annotate(address, &text);
            if annotated.refs.iter().any(|r| hit(*r)) {
                if found.len() == limit {
                    more = true;
                    return false;
                }
                let function = image
                    .function_containing(address)
                    .map(|start| {
                        image
                            .describe(address)
                            .unwrap_or_else(|| image.function_name(start))
                    })
                    .unwrap_or_else(|| section.label());
                found.push(Xref {
                    address,
                    function,
                    instruction: annotated.text,
                });
            }
            true
        })
        .await?;
        if more {
            break;
        }
    }
    Ok(Xrefs { found, more })
}
