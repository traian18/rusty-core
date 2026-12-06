//! Disassembly through objdump, annotated: a function's instructions, and
//! every instruction in the code that reaches an address (cross-references).

pub mod annotate;
pub mod objdump;
mod xrefs;

use std::path::Path;
use std::time::Duration;

use rusty_tool_api::CancellationToken;
use serde::Serialize;

use crate::image::{Arch, Image};
use annotate::{Annotated, Annotator};
use objdump::Line;
pub use xrefs::{find as xrefs, pointers_to, Xref, Xrefs};

pub const MAX_INSTRUCTIONS: usize = 400;

#[derive(Debug, Serialize)]
pub struct Listing {
    /// The function the listing starts in, as `name` or `name+0x10`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    pub lines: Vec<String>,
    /// More instructions follow in the function: ask again from `next`.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "crate::hex::serialize_option"
    )]
    pub next: Option<u64>,
}

/// Up to `count` instructions from `start`, not past the end of its function.
pub async fn listing(
    image: &Image,
    file: &Path,
    start: u64,
    count: usize,
    cancel: &CancellationToken,
) -> Result<Listing, String> {
    let section = image
        .section_at(start)
        .filter(|s| s.code)
        .ok_or_else(|| format!("{start:#x} is not in a code section"))?;
    let count = count.clamp(1, MAX_INSTRUCTIONS);
    let widest = if matches!(image.arch, Arch::X86_64 | Arch::X86) {
        15
    } else {
        4
    };
    let function_end = match image.function_containing(start) {
        Some(function) => image.function_end(function),
        None => section.address + section.size,
    };
    let stop = function_end.min(start.saturating_add((count as u64 + 1) * widest));
    let tool = objdump::locate().await?;
    let args = objdump::arguments(&tool, image, file, start, stop)?;
    let mut annotator = Annotator::new(image);
    let mut lines: Vec<Annotated> = Vec::new();
    let mut next = None;
    objdump::stream(
        &tool,
        &args,
        Duration::from_secs(60),
        cancel,
        |line| match line {
            Line::Instruction { address, text } => {
                if lines.len() == count {
                    next = Some(address);
                    return false;
                }
                lines.push(annotator.annotate(address, &text));
                true
            }
            Line::Relocation(text) => {
                if let Some(last) = lines.last_mut() {
                    last.text = format!(
                        "{}  ; reloc {}",
                        last.text,
                        text.split_whitespace().nth(1).unwrap_or(&text)
                    );
                }
                true
            }
            Line::Label => true,
        },
    )
    .await?;
    if next.is_none() && stop < function_end {
        next = Some(stop);
    }
    if lines.is_empty() {
        return Err(format!(
            "objdump printed no instructions for {start:#x}..{stop:#x}"
        ));
    }
    Ok(Listing {
        function: image.describe(start),
        lines: lines.iter().map(Annotated::line).collect(),
        next,
    })
}
