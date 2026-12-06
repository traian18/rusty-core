//! Running objdump over an address range and reading its lines as they come.
//!
//! `llvm-objdump` reads every format (on macOS `objdump` is llvm-objdump);
//! GNU objdump reads ELF and PE. The output of both is close enough to read
//! with one pattern: `  <hex address>:  <instruction>`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use rusty_tool_api::CancellationToken;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::OnceCell;

use crate::image::{Arch, Format, Image};

#[derive(Debug, Clone)]
pub struct Objdump {
    pub path: PathBuf,
    pub llvm: bool,
}

/// One line of output that matters.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    /// `0000000100003ecc <_check>:`: a symbol starts.
    Label,
    Instruction {
        address: u64,
        text: String,
    },
    /// An object file's relocation, belonging to the instruction before it.
    Relocation(String),
}

static FOUND: OnceCell<Result<Objdump, String>> = OnceCell::const_new();

/// The objdump to use, found once.
pub async fn locate() -> Result<Objdump, String> {
    FOUND.get_or_init(find).await.clone()
}

async fn find() -> Result<Objdump, String> {
    let mut candidates: Vec<PathBuf> = ["llvm-objdump"].iter().filter_map(|n| on_path(n)).collect();
    candidates.extend(
        [
            "/opt/homebrew/opt/llvm/bin/llvm-objdump",
            "/usr/local/opt/llvm/bin/llvm-objdump",
        ]
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.is_file()),
    );
    candidates.extend(on_path("objdump"));
    for path in candidates {
        let Ok(out) = Command::new(&path).arg("--version").output().await else {
            continue;
        };
        let version = String::from_utf8_lossy(&out.stdout);
        if out.status.success() {
            return Ok(Objdump {
                llvm: version.contains("LLVM"),
                path,
            });
        }
    }
    Err(
        "no objdump found: install LLVM (it ships llvm-objdump), or binutils for GNU objdump"
            .into(),
    )
}

fn on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// The arguments for `[start, stop)` of `image` (read from `file`).
pub fn arguments(
    objdump: &Objdump,
    image: &Image,
    file: &Path,
    start: u64,
    stop: u64,
) -> Result<Vec<String>, String> {
    if image.format == Format::MachO && !objdump.llvm {
        return Err("GNU objdump does not read Mach-O: install LLVM (llvm-objdump)".into());
    }
    let mut args = vec!["-d".to_string(), "--no-show-raw-insn".to_string()];
    if matches!(image.arch, Arch::X86_64 | Arch::X86) {
        args.push(
            if objdump.llvm {
                "--x86-asm-syntax=intel"
            } else {
                "-Mintel"
            }
            .to_string(),
        );
    }
    let (mut from, mut to) = (start, stop);
    if image.kind == "object" {
        args.push("-r".into());
    }
    if image.format == Format::Elf && image.kind == "object" {
        // An ELF object's sections all start at 0 for objdump; this crate
        // gives each its file offset. Ask in objdump's terms, print in ours.
        let offset = image.section_at(start).and_then(|s| s.offset).unwrap_or(0);
        from -= offset;
        to -= offset;
        args.push(format!("--adjust-vma={offset:#x}"));
    }
    args.push(format!("--start-address={from:#x}"));
    args.push(format!("--stop-address={to:#x}"));
    args.push(file.display().to_string());
    Ok(args)
}

fn patterns() -> &'static (Regex, Regex, Regex) {
    static PATTERNS: OnceLock<(Regex, Regex, Regex)> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        (
            Regex::new(r"^\s*(?:0x)?([0-9a-fA-F]+):\s+(\S.*)$").expect("instruction"),
            Regex::new(r"^[0-9a-fA-F]+ <.+>:\s*$").expect("label"),
            Regex::new(r"^\s+[0-9a-fA-F]+:\s+(R_\S+\s+.+)$").expect("relocation"),
        )
    })
}

pub fn parse_line(line: &str) -> Option<Line> {
    let (instruction, label, relocation) = patterns();
    if label.is_match(line) {
        return Some(Line::Label);
    }
    if let Some(found) = relocation.captures(line) {
        return Some(Line::Relocation(squash(&found[1])));
    }
    let found = instruction.captures(line)?;
    let text = squash(&found[2]);
    if text.starts_with('<') || text == "..." {
        return None;
    }
    Some(Line::Instruction {
        address: u64::from_str_radix(&found[1], 16).ok()?,
        text,
    })
}

/// Tabs and runs of spaces to one space.
fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Runs objdump and hands each line to `on_line` until it returns `false`,
/// the output ends, `limit` passes or `cancel` fires.
pub async fn stream(
    objdump: &Objdump,
    args: &[String],
    limit: Duration,
    cancel: &CancellationToken,
    mut on_line: impl FnMut(Line) -> bool,
) -> Result<(), String> {
    let mut child = Command::new(&objdump.path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("could not run {}: {e}", objdump.path.display()))?;
    let stdout = child.stdout.take().ok_or("objdump has no output")?;
    let mut lines = BufReader::new(stdout).lines();
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        let next = tokio::select! {
            next = lines.next_line() => next,
            () = tokio::time::sleep_until(deadline) => return Err(format!("objdump took longer than {}s", limit.as_secs())),
            () = cancel.cancelled() => return Err("cancelled".into()),
        };
        match next {
            Ok(Some(text)) => {
                if let Some(line) = parse_line(&text) {
                    if !on_line(line) {
                        return Ok(());
                    }
                }
            }
            Ok(None) => break,
            Err(e) => return Err(format!("reading objdump: {e}")),
        }
    }
    let out = child.wait_with_output().await.map_err(|e| e.to_string())?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "objdump failed: {}",
            stderr.lines().take(3).collect::<Vec<_>>().join(" ")
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llvm_and_gnu_lines_read_the_same() {
        assert_eq!(
            parse_line("100003ed8:     \tadd\tx1, x1, #0xf74"),
            Some(Line::Instruction {
                address: 0x100003ed8,
                text: "add x1, x1, #0xf74".into()
            })
        );
        assert_eq!(
            parse_line("  401136:\tlea    rdi,[rip+0xec7]        # 402004 <_IO_stdin_used+0x4>"),
            Some(Line::Instruction {
                address: 0x401136,
                text: "lea rdi,[rip+0xec7] # 402004 <_IO_stdin_used+0x4>".into()
            })
        );
        assert_eq!(parse_line("0000000100003ecc <_check>:"), Some(Line::Label));
        assert_eq!(
            parse_line("\t\t0000000000000051:  R_X86_64_PLT32\tprintf-0x4"),
            Some(Line::Relocation("R_X86_64_PLT32 printf-0x4".into()))
        );
        assert_eq!(parse_line("Disassembly of section __TEXT,__text:"), None);
    }
}
