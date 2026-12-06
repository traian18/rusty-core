//! Where `frida-trace` is, and the command line for a trace.
//!
//! frida-trace instruments functions in a process it spawns (`-f`) or
//! attaches to (`-p`, `-n`): `-i` and `-x` include and exclude functions
//! (`module!function`, globs; order counts), `-I` whole modules, `-m`
//! Objective-C methods (`-[NSURLSession dataTaskWithRequest:]`), `-a`
//! unexported functions by `module!0xoffset`. `-d` adds the module to each
//! line. Arguments after `--` go to the spawned program.

use std::path::PathBuf;

/// What to trace and in which process.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub target: Target,
    pub functions: Vec<String>,
    pub exclude: Vec<String>,
    pub modules: Vec<String>,
    pub objc_methods: Vec<String>,
    pub offsets: Vec<String>,
    pub decorate: bool,
}

#[derive(Debug, Clone)]
pub enum Target {
    Spawn { program: String, args: Vec<String> },
    Pid(u32),
    Name(String),
}

impl Default for Target {
    fn default() -> Self {
        Self::Pid(0)
    }
}

impl Target {
    pub fn describe(&self) -> String {
        match self {
            Self::Spawn { program, args } if args.is_empty() => program.clone(),
            Self::Spawn { program, args } => format!("{program} {}", args.join(" ")),
            Self::Pid(pid) => format!("process {pid}"),
            Self::Name(name) => format!("process {name}"),
        }
    }
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.functions.is_empty()
            && self.modules.is_empty()
            && self.objc_methods.is_empty()
            && self.offsets.is_empty()
    }

    pub fn arguments(&self) -> Vec<String> {
        let mut args = Vec::new();
        if self.decorate {
            args.push("-d".to_string());
        }
        let mut pairs = |flag: &str, values: &[String]| {
            for value in values {
                args.push(flag.to_string());
                args.push(value.clone());
            }
        };
        pairs("-I", &self.modules);
        pairs("-i", &self.functions);
        pairs("-m", &self.objc_methods);
        pairs("-a", &self.offsets);
        // Exclusions last: frida-trace applies the options in order.
        pairs("-x", &self.exclude);
        match &self.target {
            Target::Spawn {
                program,
                args: program_args,
            } => {
                args.push("-f".into());
                args.push(program.clone());
                if !program_args.is_empty() {
                    args.push("--".into());
                    args.extend(program_args.iter().cloned());
                }
            }
            Target::Pid(pid) => {
                args.push("-p".into());
                args.push(pid.to_string());
            }
            Target::Name(name) => {
                args.push("-n".into());
                args.push(name.clone());
            }
        }
        args
    }
}

/// `frida-trace` on PATH or in a Python user or Homebrew bin folder.
pub fn locate() -> Result<PathBuf, String> {
    let mut folders: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        folders.push(home.join(".local/bin"));
        if let Ok(versions) = std::fs::read_dir(home.join("Library/Python")) {
            folders.extend(versions.flatten().map(|v| v.path().join("bin")));
        }
    }
    folders.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    folders
        .into_iter()
        .map(|dir| dir.join("frida-trace"))
        .find(|p| p.is_file())
        .ok_or_else(|| {
            "frida-trace is not installed: pip install frida-tools (or pipx install frida-tools)"
                .to_string()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn includes_come_before_excludes_and_program_arguments_after_a_separator() {
        let plan = Plan {
            target: Target::Spawn {
                program: "/w/server".into(),
                args: vec!["--port".into(), "8080".into()],
            },
            functions: vec!["open*".into(), "libssl.dylib!SSL_write".into()],
            exclude: vec!["openat".into()],
            objc_methods: vec!["-[NSURLSession dataTaskWithRequest:]".into()],
            decorate: true,
            ..Default::default()
        };
        assert_eq!(
            plan.arguments(),
            [
                "-d",
                "-i",
                "open*",
                "-i",
                "libssl.dylib!SSL_write",
                "-m",
                "-[NSURLSession dataTaskWithRequest:]",
                "-x",
                "openat",
                "-f",
                "/w/server",
                "--",
                "--port",
                "8080"
            ]
        );
        let attach = Plan {
            target: Target::Pid(42),
            functions: vec!["recv".into()],
            ..Default::default()
        };
        assert_eq!(attach.arguments(), ["-i", "recv", "-p", "42"]);
    }
}
