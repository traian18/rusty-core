//! What `agent_wait` may wait for: work running on another system. A command
//! that only looks at this machine (a build, a test run, a file, a process, a
//! dev server) or only passes time is refused, whatever the model calls it.

use std::path::Path;

/// The kinds of outside work a wait is for, as a model names them.
pub(super) const KINDS: &[&str] = &["ci_run", "deployment", "release", "remote_job"];

/// Programs that never tell about work on another system.
const LOCAL: &[&str] = &[
    // Passing time, or a shell line that could hide anything.
    "sleep",
    "timeout",
    "echo",
    "printf",
    "true",
    "false",
    "date",
    "test",
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "cmd",
    "powershell",
    "pwsh", // Files and processes here.
    "cat",
    "ls",
    "head",
    "tail",
    "grep",
    "rg",
    "find",
    "stat",
    "wc",
    "sed",
    "awk",
    "ps",
    "pgrep",
    "lsof",
    "kill",
    "nc", // Builds and tests here.
    "make",
    "cmake",
    "ninja",
    "gradle",
    "gradlew",
    "mvn",
    "mvnw",
    "go",
    "rustc",
    "rustfmt",
    "tsc",
    "pytest",
    "tox",
    "jest",
    "vitest",
    "eslint",
    "vite",
    "playwright",
    "xcodebuild",
    "swift",
];

/// Programs that mostly work here, with the subcommands that ask a remote
/// service (a registry, a Git host).
const REMOTE_SUBCOMMANDS: &[(&str, &[&str])] = &[
    ("git", &["ls-remote"]),
    ("npm", &["view", "info", "show"]),
    ("pnpm", &["view", "info", "show"]),
    ("yarn", &["info", "npm"]),
    ("cargo", &["search", "info"]),
    ("docker", &["manifest"]),
    ("podman", &["manifest"]),
];

const THIS_MACHINE: &[&str] = &["localhost", "127.0.0.1", "0.0.0.0", "[::1]"];

/// Refuses a kind that is not outside work.
pub(super) fn check_kind(kind: Option<&str>) -> Result<(), String> {
    match kind {
        Some(kind) if KINDS.contains(&kind) => Ok(()),
        _ => Err(format!(
            "agent_wait needs `waiting_for`, one of {}. For anything else do not wait: go on with your work, or end your turn.",
            KINDS.join(", ")
        )),
    }
}

/// Refuses a check that cannot tell about work on another system.
pub(super) fn check_command(program: &str, args: &[String]) -> Result<(), String> {
    let name = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
        .to_ascii_lowercase();
    let name = [".exe", ".cmd", ".bat"]
        .iter()
        .find_map(|extension| name.strip_suffix(extension))
        .unwrap_or(&name);
    let remote = REMOTE_SUBCOMMANDS
        .iter()
        .find(|(program, _)| *program == name)
        .map(|(_, subcommands)| {
            args.first()
                .is_some_and(|first| subcommands.contains(&first.as_str()))
        });
    let here = args
        .iter()
        .any(|arg| THIS_MACHINE.iter().any(|host| arg.contains(host)));
    if LOCAL.contains(&name) || remote == Some(false) || here {
        return Err(format!(
            "Not waiting: `{}` only looks at this machine, and agent_wait is only for work running on another system (a CI run, a deployment, a release). Run local commands and checks directly, read a background job with job_output, and otherwise go on with your work.",
            std::iter::once(program)
                .chain(args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    Ok(())
}
