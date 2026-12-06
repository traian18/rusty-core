//! Which debug adapter runs a target, where it is installed, and the
//! `launch`/`attach` arguments each one expects.
//!
//! - `lldb`: `lldb-dap` (LLVM; on macOS also through `xcrun`). Native code:
//!   C, C++, Rust, Swift, Go, and binaries without source (disassembly,
//!   memory, instruction breakpoints).
//! - `debugpy`: Python, through `python -m debugpy.adapter`.
//! - `delve`: Go, through `dlv dap` over a local TCP port.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdapterKind {
    Lldb,
    Debugpy,
    Delve,
}

impl AdapterKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lldb => "lldb",
            Self::Debugpy => "debugpy",
            Self::Delve => "delve",
        }
    }

    /// The adapter for `program` when none is named: Python files and
    /// modules go to debugpy, Go sources to delve, everything else to lldb.
    pub fn infer(program: &str, module: bool) -> Self {
        let lower = program.to_ascii_lowercase();
        if module || lower.ends_with(".py") {
            Self::Debugpy
        } else if lower.ends_with(".go") || lower.ends_with("go.mod") {
            Self::Delve
        } else {
            Self::Lldb
        }
    }
}

/// What to start under the debugger.
#[derive(Debug, Clone, Default)]
pub struct LaunchSpec {
    pub program: String,
    /// `python -m <module>` instead of a script.
    pub module: Option<String>,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub stop_on_entry: bool,
}

/// A located adapter: how to start it.
#[derive(Debug, Clone)]
pub struct Located {
    pub kind: AdapterKind,
    pub command: PathBuf,
    pub args: Vec<String>,
    /// The interpreter debugpy should run the target with.
    pub python: Option<PathBuf>,
}

/// The adapter for `kind`, or what to install.
pub async fn locate(kind: AdapterKind, cwd: &Path) -> Result<Located, String> {
    match kind {
        AdapterKind::Lldb => locate_lldb().await.map(|command| Located {
            kind,
            command,
            args: Vec::new(),
            python: None,
        }),
        AdapterKind::Debugpy => locate_debugpy(cwd).await.map(|python| Located {
            kind,
            command: python.clone(),
            args: vec!["-m".into(), "debugpy.adapter".into()],
            python: Some(python),
        }),
        AdapterKind::Delve => find_on_path("dlv")
            .map(|command| Located {
                kind,
                command,
                args: vec!["dap".into(), "--listen=127.0.0.1:0".into()],
                python: None,
            })
            .ok_or_else(|| {
                "delve (dlv) is not installed: go install github.com/go-delve/delve/cmd/dlv@latest"
                    .to_string()
            }),
    }
}

async fn locate_lldb() -> Result<PathBuf, String> {
    for name in ["lldb-dap", "lldb-vscode"] {
        if let Some(path) = find_on_path(name) {
            return Ok(path);
        }
    }
    for path in [
        "/opt/homebrew/opt/llvm/bin/lldb-dap",
        "/usr/local/opt/llvm/bin/lldb-dap",
    ] {
        if Path::new(path).is_file() {
            return Ok(PathBuf::from(path));
        }
    }
    if cfg!(target_os = "macos") {
        if let Ok(out) = Command::new("xcrun")
            .args(["-f", "lldb-dap"])
            .output()
            .await
        {
            let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if out.status.success() && Path::new(&path).is_file() {
                return Ok(PathBuf::from(path));
            }
        }
    }
    Err(
        "lldb-dap is not installed: on macOS install Xcode or its command line tools \
         (xcode-select --install); elsewhere install LLVM's lldb (it ships lldb-dap)"
            .to_string(),
    )
}

/// A Python that can import debugpy: the project's virtualenv first.
async fn locate_debugpy(cwd: &Path) -> Result<PathBuf, String> {
    let mut candidates: Vec<PathBuf> = [".venv", "venv", "env"]
        .iter()
        .map(|dir| cwd.join(dir).join("bin/python"))
        .filter(|path| path.is_file())
        .collect();
    candidates.extend(
        ["python3", "python"]
            .iter()
            .filter_map(|name| find_on_path(name)),
    );
    for python in &candidates {
        let ok = Command::new(python)
            .args(["-c", "import debugpy"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|status| status.success());
        if ok {
            return Ok(python.clone());
        }
    }
    Err(match candidates.first() {
        Some(python) => format!(
            "debugpy is not installed for {}: {} -m pip install debugpy",
            python.display(),
            python.display()
        ),
        None => "no Python interpreter found on PATH".to_string(),
    })
}

/// `name` on `PATH`, if it is there.
pub fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// The `launch` request's arguments for `located`.
pub fn launch_arguments(located: &Located, spec: &LaunchSpec) -> Value {
    let cwd = spec.cwd.display().to_string();
    match located.kind {
        AdapterKind::Lldb => {
            let env: Vec<String> = spec.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
            json!({
                "program": spec.program, "args": spec.args, "cwd": cwd, "env": env,
                "stopOnEntry": spec.stop_on_entry,
            })
        }
        AdapterKind::Debugpy => {
            let mut arguments = json!({
                "args": spec.args, "cwd": cwd, "env": spec.env, "stopOnEntry": spec.stop_on_entry,
                "justMyCode": false, "console": "internalConsole", "redirectOutput": true,
            });
            if let Some(python) = &located.python {
                arguments["python"] = json!([python.display().to_string()]);
            }
            match &spec.module {
                Some(module) => arguments["module"] = json!(module),
                None => arguments["program"] = json!(spec.program),
            }
            arguments
        }
        AdapterKind::Delve => {
            let source = spec.program.ends_with(".go") || Path::new(&spec.program).is_dir();
            json!({
                "mode": if source { "debug" } else { "exec" },
                "program": spec.program, "args": spec.args, "cwd": cwd, "env": spec.env,
                "stopOnEntry": spec.stop_on_entry,
            })
        }
    }
}

/// The `attach` request's arguments for a running process.
pub fn attach_arguments(kind: AdapterKind, pid: u32) -> Value {
    match kind {
        AdapterKind::Lldb => json!({ "pid": pid }),
        AdapterKind::Debugpy => json!({ "processId": pid, "justMyCode": false }),
        AdapterKind::Delve => json!({ "mode": "local", "processId": pid }),
    }
}

/// A running adapter and the stream to talk to it over.
pub struct Started {
    pub child: Child,
    /// The adapter's own error output (crash reports, missing modules).
    pub stderr: Option<tokio::process::ChildStderr>,
    pub reader: Box<dyn tokio::io::AsyncRead + Send + Unpin>,
    pub writer: Box<dyn tokio::io::AsyncWrite + Send + Unpin>,
}

/// Starts the adapter. Over stdio for lldb and debugpy; delve prints the
/// port it listens on, and is reached over TCP.
pub async fn start(located: &Located, cwd: &Path) -> Result<Started, String> {
    let mut command = Command::new(&located.command);
    command
        .args(&located.args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|e| format!("could not start {}: {e}", located.command.display()))?;
    let stdout = child.stdout.take().ok_or("the adapter has no stdout")?;
    let stdin = child.stdin.take().ok_or("the adapter has no stdin")?;
    let stderr = child.stderr.take();
    if located.kind != AdapterKind::Delve {
        return Ok(Started {
            child,
            stderr,
            reader: Box::new(stdout),
            writer: Box::new(stdin),
        });
    }
    let address = delve_address(stdout).await?;
    let stream = tokio::net::TcpStream::connect(&address)
        .await
        .map_err(|e| format!("could not reach delve at {address}: {e}"))?;
    let (reader, writer) = stream.into_split();
    Ok(Started {
        child,
        stderr,
        reader: Box::new(reader),
        writer: Box::new(writer),
    })
}

/// Reads `DAP server listening at: 127.0.0.1:PORT` from delve's output, and
/// keeps draining it afterwards so delve never blocks on a full pipe.
async fn delve_address(stdout: tokio::process::ChildStdout) -> Result<String, String> {
    let (found, address) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let mut found = Some(found);
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some((_, address)) = line.split_once("listening at:") {
                if let Some(found) = found.take() {
                    let _ = found.send(address.trim().to_string());
                }
            }
        }
    });
    match tokio::time::timeout(std::time::Duration::from_secs(15), address).await {
        Ok(Ok(address)) => Ok(address),
        _ => Err("delve did not say where it listens".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_adapter_follows_the_program() {
        assert_eq!(
            AdapterKind::infer("tools/run.py", false),
            AdapterKind::Debugpy
        );
        assert_eq!(
            AdapterKind::infer("http.server", true),
            AdapterKind::Debugpy
        );
        assert_eq!(AdapterKind::infer("cmd/main.go", false), AdapterKind::Delve);
        assert_eq!(
            AdapterKind::infer("/Applications/Foo.app/Contents/MacOS/Foo", false),
            AdapterKind::Lldb
        );
        assert_eq!(
            AdapterKind::infer("target/debug/app", false),
            AdapterKind::Lldb
        );
    }

    #[test]
    fn debugpy_gets_a_module_or_a_program_and_its_interpreter() {
        let located = Located {
            kind: AdapterKind::Debugpy,
            command: "/usr/bin/python3".into(),
            args: vec![],
            python: Some("/usr/bin/python3".into()),
        };
        let spec = LaunchSpec {
            program: "x.py".into(),
            module: Some("pkg.main".into()),
            ..Default::default()
        };
        let arguments = launch_arguments(&located, &spec);
        assert_eq!(arguments["module"], "pkg.main");
        assert!(arguments.get("program").is_none());
        assert_eq!(arguments["python"][0], "/usr/bin/python3");
    }

    #[test]
    fn lldb_gets_its_environment_as_assignments() {
        let located = Located {
            kind: AdapterKind::Lldb,
            command: "lldb-dap".into(),
            args: vec![],
            python: None,
        };
        let spec = LaunchSpec {
            program: "/bin/ls".into(),
            env: [("RUST_LOG".to_string(), "debug".to_string())].into(),
            ..Default::default()
        };
        assert_eq!(
            launch_arguments(&located, &spec)["env"][0],
            "RUST_LOG=debug"
        );
    }
}
