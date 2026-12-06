//! Paths the model gives: relative to the workspace or absolute, resolved
//! the way the adapter will see them (symlinks followed, so `/var` and
//! `/private/var` on macOS name the same file).

use std::path::{Path, PathBuf};

/// A source file for a breakpoint. It must exist: a point in a missing
/// file never fires and the adapter would not say why.
pub fn source_path(workspace: &Path, file: &str) -> Result<PathBuf, String> {
    let path = workspace.join(file.trim());
    path.canonicalize()
        .map_err(|_| format!("{} does not exist", path.display()))
}

/// A working directory, inside or outside the workspace.
pub fn directory(workspace: &Path, dir: Option<&str>) -> Result<PathBuf, String> {
    let path = match dir.map(str::trim).filter(|d| !d.is_empty()) {
        Some(dir) => workspace.join(dir),
        None => workspace.to_path_buf(),
    };
    let path = path
        .canonicalize()
        .map_err(|_| format!("{} does not exist", path.display()))?;
    if path.is_dir() {
        Ok(path)
    } else {
        Err(format!("{} is not a directory", path.display()))
    }
}

/// The program to launch: a path relative to `cwd`, an absolute path, or a
/// command found on PATH. A Python module or Go package is passed as given.
pub fn program_path(cwd: &Path, program: &str) -> Result<String, String> {
    let program = program.trim();
    let candidate = cwd.join(program);
    if candidate.exists() {
        return candidate
            .canonicalize()
            .map(|p| p.display().to_string())
            .map_err(|e| e.to_string());
    }
    if !program.contains('/') {
        if let Some(found) = crate::adapter::find_on_path(program) {
            return Ok(found.display().to_string());
        }
    }
    Err(format!(
        "{} does not exist (relative paths are from {})",
        program,
        cwd.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_resolve_from_the_workspace_and_must_exist() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.py"), "print(1)").unwrap();
        let found = source_path(dir.path(), "main.py").unwrap();
        assert_eq!(found, dir.path().canonicalize().unwrap().join("main.py"));
        assert!(source_path(dir.path(), "missing.py")
            .unwrap_err()
            .contains("does not exist"));
        assert!(directory(dir.path(), Some("main.py"))
            .unwrap_err()
            .contains("not a directory"));
        assert_eq!(
            directory(dir.path(), None).unwrap(),
            dir.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn a_bare_command_is_found_on_path() {
        let dir = tempfile::tempdir().unwrap();
        assert!(program_path(dir.path(), "sh").unwrap().ends_with("/sh"));
        assert!(program_path(dir.path(), "./nope").is_err());
    }
}
