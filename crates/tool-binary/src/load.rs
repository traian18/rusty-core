//! Which file a path names (an app bundle names its main executable), and
//! the last image read, kept so a run of calls on one binary parses it once.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use tokio::sync::Mutex;

use crate::image::Image;
use crate::parse;

/// Larger files are refused: reading one whole would cost too much memory.
const MAX_BYTES: u64 = 1 << 30;

#[derive(Clone)]
pub struct Loaded {
    pub path: PathBuf,
    pub image: Arc<Image>,
    pub arches: Vec<String>,
    /// The image on its own, for tools that read a file: the path itself, or
    /// a temporary copy of a universal binary's slice.
    slice: Option<Arc<tempfile::NamedTempFile>>,
}

impl Loaded {
    pub fn file(&self) -> &Path {
        self.slice.as_ref().map_or(&self.path, |slice| slice.path())
    }
}

struct Cached {
    modified: Option<SystemTime>,
    arch: Option<String>,
    loaded: Loaded,
}

#[derive(Default)]
pub struct Loader {
    last: Mutex<Option<Cached>>,
}

impl Loader {
    pub async fn load(
        &self,
        workspace: &Path,
        path: &str,
        arch: Option<&str>,
    ) -> Result<Loaded, String> {
        let path = resolve(workspace, path)?;
        let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.len() > MAX_BYTES {
            return Err(format!("{} is larger than 1 GiB", path.display()));
        }
        let modified = meta.modified().ok();
        let mut last = self.last.lock().await;
        if let Some(cached) = last.as_ref() {
            if cached.loaded.path == path
                && cached.modified == modified
                && cached.arch.as_deref() == arch
            {
                return Ok(cached.loaded.clone());
            }
        }
        let data = tokio::fs::read(&path)
            .await
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let want = arch.map(str::to_string);
        let parsed = tokio::task::spawn_blocking(move || parse::parse(&data, want.as_deref()))
            .await
            .map_err(|e| format!("parsing failed: {e}"))??;
        let slice = if parsed.arches.len() > 1 {
            let mut file = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
            std::io::Write::write_all(&mut file, &parsed.image.bytes).map_err(|e| e.to_string())?;
            Some(Arc::new(file))
        } else {
            None
        };
        let loaded = Loaded {
            path,
            image: Arc::new(parsed.image),
            arches: parsed.arches,
            slice,
        };
        *last = Some(Cached {
            modified,
            arch: arch.map(str::to_string),
            loaded: loaded.clone(),
        });
        Ok(loaded)
    }
}

/// The executable `path` names: relative to the workspace, `~/` expanded,
/// and an `.app` or `.framework` bundle resolved to its main executable.
pub fn resolve(workspace: &Path, path: &str) -> Result<PathBuf, String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("needs path: the binary to read".into());
    }
    let expanded = match path.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or("no HOME")?
            .join(rest),
        None => PathBuf::from(path),
    };
    let full = if expanded.is_absolute() {
        expanded
    } else {
        workspace.join(expanded)
    };
    let full = full
        .canonicalize()
        .map_err(|e| format!("{}: {e}", full.display()))?;
    if full.is_file() {
        return Ok(full);
    }
    bundle_executable(&full).ok_or_else(|| {
        format!(
            "{} is a folder: name the executable inside it",
            full.display()
        )
    })
}

fn bundle_executable(dir: &Path) -> Option<PathBuf> {
    let stem = dir.file_stem()?.to_string_lossy().to_string();
    match dir.extension()?.to_str()? {
        "framework" => [dir.join("Versions/Current").join(&stem), dir.join(&stem)]
            .into_iter()
            .find(|p| p.is_file()),
        "app" | "appex" | "xpc" | "bundle" => {
            let macos = dir.join("Contents/MacOS");
            let plist =
                std::fs::read_to_string(dir.join("Contents/Info.plist")).unwrap_or_default();
            let named =
                regex::Regex::new(r"<key>CFBundleExecutable</key>\s*<string>([^<]+)</string>")
                    .ok()?
                    .captures(&plist)
                    .map(|c| macos.join(&c[1]))
                    .filter(|p| p.is_file());
            named
                .or_else(|| Some(macos.join(&stem)).filter(|p| p.is_file()))
                .or_else(|| {
                    let files: Vec<PathBuf> = std::fs::read_dir(&macos)
                        .ok()?
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| p.is_file())
                        .collect();
                    (files.len() == 1).then(|| files[0].clone())
                })
        }
        _ => None,
    }
}
