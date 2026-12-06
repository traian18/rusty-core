//! Decompiling one function to C-like pseudocode with Ghidra's headless
//! analyzer, when it is installed.
//!
//! The first call on a binary imports and analyses it into a project kept
//! under the temp folder (minutes for a large binary); later calls reuse the
//! project. Ghidra may load an image at a different base than its headers
//! say (it rebases PIE ELF files), so the function is named by its file
//! offset, which never moves.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use rusty_tool_api::CancellationToken;
use serde::Serialize;
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::image::Image;

const SCRIPT_NAME: &str = "RustyDecompile.java";
const SCRIPT: &str = include_str!("RustyDecompile.java");
const MAX_LINES: usize = 400;
/// Importing and analysing a large binary takes a while.
pub const FIRST_CALL: Duration = Duration::from_secs(15 * 60);
const LATER_CALL: Duration = Duration::from_secs(3 * 60);

/// One Ghidra at a time: they share projects and a lot of memory.
static RUNNING: Mutex<()> = Mutex::const_new(());

#[derive(Debug, Serialize)]
pub struct Decompiled {
    pub function: String,
    pub code: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// This call imported and analysed the binary.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub analysed_now: bool,
}

/// Ghidra's `analyzeHeadless`, or how to get it.
pub fn locate() -> Result<PathBuf, String> {
    let script = if cfg!(windows) {
        "analyzeHeadless.bat"
    } else {
        "analyzeHeadless"
    };
    if let Some(found) = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|d| d.join(script))
            .find(|p| p.is_file())
    }) {
        return Ok(found);
    }
    let mut roots: Vec<PathBuf> = std::env::var_os("GHIDRA_INSTALL_DIR")
        .map(PathBuf::from)
        .into_iter()
        .collect();
    for parent in [
        "/opt/homebrew/Caskroom/ghidra",
        "/usr/local/Caskroom/ghidra",
        "/Applications",
        "/opt",
    ] {
        roots.extend(children(Path::new(parent)).into_iter().flat_map(|dir| {
            let mut found = vec![dir.clone()];
            found.extend(children(&dir));
            found
        }));
    }
    roots
        .into_iter()
        .map(|root| root.join("support").join(script))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            "Ghidra is not installed (or GHIDRA_INSTALL_DIR is not set): install it (brew install --cask ghidra, \
             with a JDK) to decompile; disassemble works without it"
                .to_string()
        })
}

fn children(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .is_some_and(|n| n.to_string_lossy().to_lowercase().contains("ghidra"))
        })
        .collect()
}

/// The project folder for this image of `path`.
fn workdir(path: &Path, image: &Image) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    image.arch.as_str().hash(&mut hasher);
    image.bytes.len().hash(&mut hasher);
    if let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) {
        modified.hash(&mut hasher);
    }
    std::env::temp_dir()
        .join("rusty-ghidra")
        .join(format!("{:016x}", hasher.finish()))
}

/// The `analyzeHeadless` arguments: import (with analysis) the first time,
/// then open the saved project read-only without analysing again.
pub fn arguments(dir: &Path, imported: bool, offset: u64, out: &Path) -> Vec<String> {
    let mut args = vec![
        dir.join("project").display().to_string(),
        "rusty".to_string(),
    ];
    if imported {
        args.extend([
            "-process".into(),
            "image".into(),
            "-noanalysis".into(),
            "-readOnly".into(),
        ]);
    } else {
        args.extend(["-import".into(), dir.join("image").display().to_string()]);
    }
    args.extend([
        "-scriptPath".into(),
        dir.display().to_string(),
        "-postScript".into(),
        SCRIPT_NAME.into(),
        offset.to_string(),
        out.display().to_string(),
    ]);
    args
}

pub async fn decompile(
    path: &Path,
    image: &Image,
    address: u64,
    cancel: &CancellationToken,
) -> Result<Decompiled, String> {
    let analyzer = locate()?;
    let offset = image
        .file_offset(address)
        .ok_or_else(|| format!("{address:#x} has no bytes in the file"))?;
    let _one = RUNNING.lock().await;
    let dir = workdir(path, image);
    std::fs::create_dir_all(dir.join("project")).map_err(|e| format!("{}: {e}", dir.display()))?;
    let marker = dir.join("imported");
    let imported = marker.is_file();
    if !imported {
        std::fs::write(dir.join("image"), &image.bytes).map_err(|e| e.to_string())?;
    }
    std::fs::write(dir.join(SCRIPT_NAME), SCRIPT).map_err(|e| e.to_string())?;
    let out = dir.join(format!("out-{offset:x}.txt"));
    let _ = std::fs::remove_file(&out);
    // Ghidra logs a lot: to a file, so a full pipe never stalls it.
    let log_path = dir.join("ghidra.log");
    let log = std::fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let log_err = log.try_clone().map_err(|e| e.to_string())?;
    let mut child = Command::new(&analyzer)
        .args(arguments(&dir, imported, offset, &out))
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("could not run {}: {e}", analyzer.display()))?;
    let limit = if imported { LATER_CALL } else { FIRST_CALL };
    let finished = tokio::select! {
        status = child.wait() => status.map_err(|e| e.to_string())?,
        () = tokio::time::sleep(limit) => return Err(format!("Ghidra took longer than {} minutes", limit.as_secs() / 60)),
        () = cancel.cancelled() => return Err("cancelled".into()),
    };
    let text = std::fs::read_to_string(&out).unwrap_or_default();
    if text.is_empty() {
        let log = std::fs::read_to_string(&log_path).unwrap_or_default();
        let tail: Vec<&str> = log
            .lines()
            .filter(|l| l.contains("ERROR") || l.contains("Exception"))
            .take(4)
            .collect();
        return Err(format!(
            "Ghidra ({finished}) wrote no result: {}",
            tail.join(" | ")
        ));
    }
    if !imported {
        let _ = std::fs::write(&marker, "");
    }
    let mut decompiled = parse_result(&text)?;
    decompiled.analysed_now = !imported;
    Ok(decompiled)
}

/// The script writes `FUNCTION <name> <entry>` and the C, or `ERROR <why>`.
pub fn parse_result(text: &str) -> Result<Decompiled, String> {
    let mut lines = text.lines();
    let first = lines.next().unwrap_or_default();
    if let Some(error) = first.strip_prefix("ERROR ") {
        return Err(format!("Ghidra: {error}"));
    }
    let function = first
        .strip_prefix("FUNCTION ")
        .ok_or("Ghidra wrote an unexpected result")?
        .to_string();
    let code: Vec<String> = lines
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect();
    let truncated = code.len() > MAX_LINES;
    Ok(Decompiled {
        function,
        code: code.into_iter().take(MAX_LINES).collect(),
        truncated,
        analysed_now: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_once_then_reuses_the_project_read_only() {
        let dir = Path::new("/tmp/rusty-ghidra/abc");
        let first = arguments(dir, false, 4096, Path::new("/tmp/out.txt"));
        assert_eq!(
            first[2..4],
            [
                "-import".to_string(),
                "/tmp/rusty-ghidra/abc/image".to_string()
            ]
        );
        assert!(first.ends_with(&[
            "RustyDecompile.java".into(),
            "4096".into(),
            "/tmp/out.txt".into()
        ]));
        let later = arguments(dir, true, 4096, Path::new("/tmp/out.txt"));
        assert_eq!(
            later[2..6],
            ["-process", "image", "-noanalysis", "-readOnly"].map(String::from)
        );
    }

    #[test]
    fn reads_the_scripts_result() {
        let done = parse_result(
            "FUNCTION check 00403ecc\nint check(char *k)\n{\n  return strcmp(k,\"x\") == 0;\n}\n",
        )
        .unwrap();
        assert_eq!(done.function, "check 00403ecc");
        assert_eq!(done.code.len(), 4);
        assert!(parse_result("ERROR no function at 00401000")
            .unwrap_err()
            .contains("no function"));
    }
}
