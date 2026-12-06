//! What each instruction reaches, named: a branch's target function or
//! import, the string an `adrp`/`add` pair or a RIP-relative `lea` points
//! at, the import a pointer slot holds. objdump's own `<symbol+offset>`
//! guesses are dropped: on Mach-O it names every stub after the last
//! symbol it saw.

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;

use crate::image::{Arch, Image};

#[derive(Debug, Clone, Serialize)]
pub struct Annotated {
    #[serde(serialize_with = "crate::hex::serialize")]
    pub address: u64,
    pub text: String,
    /// Addresses the instruction reaches (branch target, data, pointer slot).
    #[serde(skip)]
    pub refs: Vec<u64>,
}

impl Annotated {
    pub fn line(&self) -> String {
        format!("{:#x}  {}", self.address, self.text)
    }
}

/// Tracks what `adrp` put in each register, within one function.
pub struct Annotator<'a> {
    image: &'a Image,
    pages: HashMap<u8, u64>,
    /// An object file: targets are not relocated yet, so they name nothing
    /// (its relocations, printed after each instruction, do).
    relocatable: bool,
}

struct Patterns {
    symbolic: Regex,
    hex: Regex,
    gnu_target: Regex,
    adrp: Regex,
    add: Regex,
    load: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        symbolic: Regex::new(r"\s*<[^<>]*>").expect("symbolic"),
        hex: Regex::new(r"0x([0-9a-fA-F]+)").expect("hex"),
        gnu_target: Regex::new(r"^([0-9a-fA-F]+)\b").expect("gnu target"),
        adrp: Regex::new(r"^adrp ([xw]\d+), 0x([0-9a-fA-F]+)").expect("adrp"),
        add: Regex::new(r"^add ([xw]\d+), ([xw]\d+), #0x([0-9a-fA-F]+)(, lsl #12)?$").expect("add"),
        load: Regex::new(r"^(?:ldr|ldrsw|ldur|str|stur|ldp|stp)\w* [^\[]*\[([xw]\d+)(?:, #(-?)0x([0-9a-fA-F]+))?\]").expect("load"),
    })
}

fn register(name: &str) -> Option<u8> {
    name.get(1..)?.parse().ok()
}

impl<'a> Annotator<'a> {
    pub fn new(image: &'a Image) -> Self {
        Self {
            image,
            pages: HashMap::new(),
            relocatable: image.kind == "object",
        }
    }

    /// A new function starts: forget the registers.
    pub fn reset(&mut self) {
        self.pages.clear();
    }

    pub fn annotate(&mut self, address: u64, raw: &str) -> Annotated {
        let p = patterns();
        let x86 = matches!(self.image.arch, Arch::X86_64 | Arch::X86);
        // Split off objdump's comment: `#` on x86, `;` on ARM (where `#` marks immediates).
        let (code, comment) = match raw.find(if x86 { '#' } else { ';' }) {
            Some(at) => (
                raw[..at].trim_end(),
                raw[at + 1..].trim_start_matches('#').trim(),
            ),
            None => (raw, ""),
        };
        let code = p.symbolic.replace_all(code, "").trim().to_string();
        let mnemonic = code
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_string();
        let operands = code[mnemonic.len()..].trim();
        let mut refs = Vec::new();
        let mut keep_comment = !comment.is_empty();
        if self.relocatable {
            let keep = !x86 && comment.starts_with('=');
            let text = if keep {
                format!("{code}  ; {comment}")
            } else {
                code
            };
            return Annotated {
                address,
                text,
                refs,
            };
        }

        if x86 {
            // llvm: `## 0x100000f72 <...>`, GNU: `# 402004 <...>`.
            if let Some(target) = first_hex(comment).or_else(|| first_bare_hex(comment)) {
                refs.push(target);
                keep_comment = false;
            }
        } else if comment.starts_with('=') {
            // ARM `; =3`: the immediate in decimal, worth keeping.
        } else if !comment.is_empty() && first_hex(comment).is_some() {
            keep_comment = false;
        }
        if mnemonic == "bl" || mnemonic == "blr" {
            // A call leaves nothing in the caller-saved registers.
            self.pages.retain(|reg, _| *reg > 18);
        }
        if is_branch(&mnemonic) {
            if let Some(target) = first_hex(operands).or_else(|| {
                p.gnu_target
                    .captures(operands)
                    .and_then(|c| u64::from_str_radix(&c[1], 16).ok())
            }) {
                refs.push(target);
            }
        } else if self.image.arch == Arch::Arm64 {
            self.track_arm64(&code, &mnemonic, &mut refs);
        }
        if mnemonic == "adr" {
            refs.extend(first_hex(operands));
        }

        let mut text = code.clone();
        let mut notes: Vec<String> = Vec::new();
        if keep_comment {
            notes.push(comment.to_string());
        }
        for target in &refs {
            if let Some(note) = self.describe(*target, is_branch(&mnemonic)) {
                notes.push(note);
            }
        }
        if !notes.is_empty() {
            text = format!("{text}  ; {}", notes.join(", "));
        }
        Annotated {
            address,
            text,
            refs,
        }
    }

    fn track_arm64(&mut self, code: &str, mnemonic: &str, refs: &mut Vec<u64>) {
        let p = patterns();
        if let Some(found) = p.adrp.captures(code) {
            if let (Some(reg), Ok(page)) = (register(&found[1]), u64::from_str_radix(&found[2], 16))
            {
                self.pages.insert(reg, page);
            }
            return;
        }
        if let Some(found) = p.add.captures(code) {
            let (dest, src) = (register(&found[1]), register(&found[2]));
            if let (Some(dest), Some(base)) = (dest, src.and_then(|s| self.pages.get(&s).copied()))
            {
                let mut offset = u64::from_str_radix(&found[3], 16).unwrap_or(0);
                if found.get(4).is_some() {
                    offset <<= 12;
                }
                let target = base + offset;
                refs.push(target);
                self.pages.insert(dest, target);
                return;
            }
        }
        if let Some(found) = p.load.captures(code) {
            if let Some(base) = register(&found[1]).and_then(|r| self.pages.get(&r).copied()) {
                let offset =
                    u64::from_str_radix(found.get(3).map_or("0", |m| m.as_str()), 16).unwrap_or(0);
                let target = if found.get(2).is_some_and(|m| m.as_str() == "-") {
                    base - offset
                } else {
                    base + offset
                };
                refs.push(target);
            }
        }
        // Whatever the instruction writes no longer holds a tracked address.
        let writes = !(mnemonic.starts_with("st")
            || matches!(mnemonic, "cmp" | "cmn" | "tst" | "ret" | "br" | "blr"));
        if writes {
            if let Some(dest) = code
                .split_whitespace()
                .nth(1)
                .map(|d| d.trim_end_matches(','))
                .and_then(register)
            {
                self.pages.remove(&dest);
            }
        }
    }

    /// The name, string or pointer at `target`, briefly.
    fn describe(&self, target: u64, branch: bool) -> Option<String> {
        let image = self.image;
        if branch {
            return image.describe(target);
        }
        if let Some(name) = image.name_at(target) {
            return Some(name.to_string());
        }
        let section = image.section_at(target)?;
        if section.name.contains("cfstring") {
            let pointer = image.read_pointer(target + 2 * (image.bits as u64 / 8))?;
            return image.string_at(pointer).map(|s| format!("@{}", quote(&s)));
        }
        if !section.code
            && !section.name.contains("got")
            && !section.name.contains("ptr")
            && !section.name.contains("refs")
        {
            if let Some(text) = image.string_at(target) {
                return Some(quote(&text));
            }
        }
        if let Some(pointer) = image.read_pointer(target) {
            if let Some(name) = image.name_at(pointer) {
                return Some(format!("-> {name}"));
            }
            if let Some(text) = image.string_at(pointer) {
                return Some(format!("-> {}", quote(&text)));
            }
        }
        if section.code {
            return image.describe(target);
        }
        Some(format!(
            "{}+{:#x}",
            section.label(),
            target - section.address
        ))
    }
}

fn is_branch(mnemonic: &str) -> bool {
    mnemonic.starts_with('j')
        || mnemonic.starts_with("call")
        || matches!(mnemonic, "b" | "bl" | "cbz" | "cbnz" | "tbz" | "tbnz")
        || mnemonic.starts_with("b.")
}

fn first_hex(text: &str) -> Option<u64> {
    let found = patterns().hex.captures(text)?;
    u64::from_str_radix(&found[1], 16).ok()
}

/// GNU objdump's comment addresses have no `0x`.
fn first_bare_hex(text: &str) -> Option<u64> {
    let found = patterns().gnu_target.captures(text.trim())?;
    u64::from_str_radix(&found[1], 16).ok()
}

fn quote(text: &str) -> String {
    let short: String = text.chars().take(80).collect();
    let more = if text.chars().count() > 80 { "…" } else { "" };
    format!("{:?}{more}", short)
}
