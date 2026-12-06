//! Each op on a loaded binary. `Err` is a refusal the model can act on.

use regex::Regex;
use rusty_tool_api::CancellationToken;
use serde::Serialize;
use serde_json::{json, Value};

use super::input::{BinaryInput, Op};
use crate::disasm::{self, MAX_INSTRUCTIONS};
use crate::hex;
use crate::hints::hints;
use crate::image::{Format, Image};
use crate::load::Loaded;
use crate::strings::{self, Query};
use crate::{decompile, signature};

const MAX_LIST: usize = 500;
const MAX_LIBRARIES: usize = 80;

pub async fn run(
    loaded: &Loaded,
    input: &BinaryInput,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let image = loaded.image.as_ref();
    match input.op {
        Op::Info => Ok(info(loaded)),
        Op::Sections => Ok(json!({ "sections": image.sections })),
        Op::Symbols => {
            let mut symbols: Vec<_> = image.symbols.iter().collect();
            symbols.sort_by_key(|s| s.address);
            Ok(page(
                "symbols",
                entries(symbols, input, |s| &s.name),
                input,
                |s| json!({ "name": s.name, "address": format!("{:#x}", s.address), "function": s.function, "size": s.size }),
            ))
        }
        Op::Exports => Ok(page(
            "exports",
            entries(image.exports.iter().collect(), input, |s| &s.name),
            input,
            |s| json!({ "name": s.name, "address": format!("{:#x}", s.address) }),
        )),
        Op::Imports => Ok(page(
            "imports",
            entries(image.imports.iter().collect(), input, |i| &i.name),
            input,
            |i| json!({ "name": i.name, "library": i.library, "address": i.addresses.first().map(|a| format!("{a:#x}")) }),
        )),
        Op::Strings => strings(image, input),
        Op::Disassemble => {
            let start = target(image, input)?;
            let count = input.limit.unwrap_or(60).min(MAX_INSTRUCTIONS);
            let listing = disasm::listing(image, loaded.file(), start, count, cancel).await?;
            Ok(json!(listing))
        }
        Op::Xrefs => xrefs(loaded, input, cancel).await,
        Op::Decompile => {
            let start = target(image, input)?;
            let function = image.function_containing(start).unwrap_or(start);
            Ok(json!(
                decompile::decompile(&loaded.path, image, function, cancel).await?
            ))
        }
        Op::Signature => Ok(json!(signature::read(&loaded.path).await?)),
    }
}

fn info(loaded: &Loaded) -> Value {
    let image = loaded.image.as_ref();
    let hints = hints(image);
    let mut libraries: Vec<&String> = image.libraries.iter().collect();
    libraries.sort();
    libraries.truncate(MAX_LIBRARIES);
    let mut answer = json!({
        "path": loaded.path.display().to_string(),
        "format": image.format,
        "arch": image.arch.as_str(),
        "bits": image.bits,
        "kind": image.kind,
        "entry": image.entry.map(|e| match image.describe(e) {
            Some(name) => format!("{e:#x} ({name})"),
            None => format!("{e:#x}"),
        }),
        "facts": image.facts,
        "libraries": libraries,
        "counts": {
            "sections": image.sections.len(),
            "symbols": image.symbols.len(),
            "imports": image.imports.len(),
            "exports": image.exports.len(),
            "function_starts": image.function_starts.len(),
        },
        "hints": hints,
    });
    if image.base != 0 {
        answer["base"] = json!(format!("{:#x}", image.base));
    }
    if loaded.arches.len() > 1 {
        answer["arches"] = json!(loaded.arches);
    }
    if image.libraries.len() > MAX_LIBRARIES {
        answer["libraries_more"] = json!(image.libraries.len() - MAX_LIBRARIES);
    }
    answer["next"] = json!(if !hints.protections.is_empty() {
        "It defends itself (see hints.protections): stop and report this before analysing further."
    } else {
        "imports and strings (with filter) show what it does; xrefs with string or name finds the code \
         that does it; disassemble or decompile that function."
    });
    answer
}

/// The entries `filter` keeps, before paging.
fn entries<'a, T>(
    all: Vec<&'a T>,
    input: &BinaryInput,
    name: impl Fn(&T) -> &String,
) -> Vec<&'a T> {
    match input.filter.as_deref().map(str::to_lowercase) {
        Some(filter) => all
            .into_iter()
            .filter(|e| name(e).to_lowercase().contains(&filter))
            .collect(),
        None => all,
    }
}

fn page<T>(key: &str, all: Vec<&T>, input: &BinaryInput, show: impl Fn(&T) -> Value) -> Value {
    let offset = input.offset.unwrap_or(0);
    let limit = input.limit.unwrap_or(100).clamp(1, MAX_LIST);
    let items: Vec<Value> = all
        .iter()
        .skip(offset)
        .take(limit)
        .map(|e| show(e))
        .collect();
    let mut answer = json!({ key: items, "total": all.len() });
    if offset + limit < all.len() {
        answer["next_offset"] = json!(offset + limit);
    }
    answer
}

fn strings(image: &Image, input: &BinaryInput) -> Result<Value, String> {
    let pattern = match &input.pattern {
        Some(pattern) => Some(Regex::new(pattern).map_err(|e| format!("pattern: {e}"))?),
        None => None,
    };
    let query = Query {
        min_length: input.min_length.unwrap_or(6).max(2),
        filter: input.filter.clone(),
        pattern,
        section: input.section.clone(),
        wide: input.wide.unwrap_or(image.format == Format::Pe),
    };
    let offset = input.offset.unwrap_or(0);
    let limit = input.limit.unwrap_or(100).clamp(1, MAX_LIST);
    let found = strings::scan(image, &query, offset, limit);
    let mut answer = json!({ "strings": found.items, "total": found.total });
    if offset + limit < found.total {
        answer["next_offset"] = json!(offset + limit);
    }
    Ok(answer)
}

/// The address `address` or `name` gives.
fn target(image: &Image, input: &BinaryInput) -> Result<u64, String> {
    if let Some(address) = &input.address {
        return hex::parse(address);
    }
    let name = input.name.as_deref().ok_or("needs address or name")?;
    image.address_of(name).ok_or_else(|| {
        format!("no symbol or import named {name}: list them with symbols or imports (filter), or give an address")
    })
}

#[derive(Serialize)]
struct Target {
    what: String,
    #[serde(serialize_with = "hex::serialize")]
    address: u64,
}

async fn xrefs(
    loaded: &Loaded,
    input: &BinaryInput,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let image = loaded.image.as_ref();
    if image.kind == "object" {
        return Err("an object file is not linked yet: its references are the relocations a disassembly shows".into());
    }
    let mut targets: Vec<(Target, u64)> = Vec::new();
    let mut import_slots = false;
    if let Some(text) = &input.string {
        let query = Query {
            min_length: 1,
            filter: Some(text.clone()),
            pattern: None,
            section: None,
            wide: image.format == Format::Pe,
        };
        for found in strings::scan(image, &query, 0, 20).items {
            let width = if found.wide { 2 } else { 1 };
            let len = (found.text.len() as u64 + 1) * width;
            targets.push((
                Target {
                    what: format!("{:?}", found.text),
                    address: found.address,
                },
                len,
            ));
        }
        if targets.is_empty() {
            return Err(format!(
                "no string contains {text:?}: try strings with a shorter filter"
            ));
        }
        let ranges: Vec<(u64, u64)> = targets
            .iter()
            .map(|(t, len)| (t.address, t.address + len))
            .collect();
        for (address, what) in disasm::pointers_to(image, &ranges).into_iter().take(40) {
            targets.push((Target { what, address }, 1));
        }
    } else if let Some(name) = &input.name {
        let import = image
            .imports
            .iter()
            .find(|i| i.name == *name || i.name.strip_prefix('_') == Some(name.as_str()));
        match import {
            Some(import) if !import.addresses.is_empty() => {
                import_slots = true;
                for address in &import.addresses {
                    targets.push((
                        Target {
                            what: import.name.clone(),
                            address: *address,
                        },
                        1,
                    ));
                }
            }
            _ => targets.push((
                Target {
                    what: name.clone(),
                    address: target(image, input)?,
                },
                1,
            )),
        }
    } else {
        let address = target(image, input)?;
        targets.push((
            Target {
                what: image.describe(address).unwrap_or_default(),
                address,
            },
            1,
        ));
    }
    let ranges: Vec<(u64, u64)> = targets
        .iter()
        .map(|(t, len)| (t.address, t.address + len))
        .collect();
    let limit = input.limit.unwrap_or(50).clamp(1, MAX_LIST);
    let mut found = disasm::xrefs(image, loaded.file(), &ranges, limit, cancel).await?;
    if import_slots {
        // An import's own stub reads its pointer slot: not a use.
        found.found.retain(|x| {
            !image
                .section_at(x.address)
                .is_some_and(|s| s.name.contains("stub"))
        });
    }
    // A hit inside a stub (an Objective-C `objc_msgSend$sel` stub) means the
    // real users are the stub's callers: follow it once.
    let stubs: Vec<(u64, u64)> = found
        .found
        .iter()
        .filter(|x| {
            image
                .section_at(x.address)
                .is_some_and(|s| s.name.contains("stub"))
        })
        .filter_map(|x| image.function_containing(x.address))
        .map(|start| (start, start + 1))
        .collect();
    if !stubs.is_empty() && found.found.len() < limit {
        let callers = disasm::xrefs(
            image,
            loaded.file(),
            &stubs,
            limit - found.found.len(),
            cancel,
        )
        .await?;
        found.more |= callers.more;
        found.found.extend(callers.found);
    }
    let targets: Vec<Target> = targets.into_iter().map(|(t, _)| t).collect();
    let mut answer = json!({ "targets": targets, "xrefs": found.found });
    if found.more {
        answer["more"] = json!(true);
    }
    if found.found.is_empty() {
        answer["note"] = json!(
            "No instruction reaches it directly. It may be reached through a table, computed at run \
             time, or used only by data; a debugger watching it at run time can tell."
        );
    }
    Ok(answer)
}
