//! Whether a guide applies to a file: its languages (by file extension)
//! and its path globs. A trigger without a file relies on the run's index,
//! which already holds only the guides in scope for the session languages.

use rusty_protocol::approaches::ApproachGuide;

/// File extensions per language name, for the languages hosts detect.
const EXTENSIONS: &[(&str, &[&str])] = &[
    ("rust", &["rs"]),
    ("typescript", &["ts", "tsx", "mts", "cts"]),
    ("javascript", &["js", "jsx", "mjs", "cjs"]),
    ("python", &["py", "pyi"]),
    ("java", &["java"]),
    ("kotlin", &["kt", "kts"]),
    ("go", &["go"]),
    ("c", &["c", "h"]),
    ("cpp", &["cpp", "cc", "cxx", "hpp", "hh", "hxx", "h"]),
    ("csharp", &["cs"]),
    ("ruby", &["rb"]),
    ("swift", &["swift"]),
    ("php", &["php"]),
    ("scala", &["scala"]),
    ("terraform", &["tf", "tfvars", "hcl"]),
    ("shell", &["sh", "bash", "zsh"]),
];

/// Whether `guide` applies to `path`. Empty languages and paths apply to
/// every file; a language this table does not know never excludes one.
pub(super) fn applies_to_file(guide: &ApproachGuide, path: &str) -> bool {
    language_matches(&guide.languages, path)
        && (guide.paths.is_empty() || guide.paths.iter().any(|glob| path_matches(glob, path)))
}

fn language_matches(languages: &[String], path: &str) -> bool {
    if languages.is_empty() {
        return true;
    }
    let extension = path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    languages.iter().any(|language| {
        match EXTENSIONS
            .iter()
            .find(|(name, _)| *name == language.as_str())
        {
            Some((_, extensions)) => extensions.contains(&extension.as_str()),
            None => true,
        }
    })
}

/// Matches `path` against `glob` (`*`, `?`, `**`). A relative glob may
/// match from any folder boundary, since paths come absolute or relative.
fn path_matches(glob: &str, path: &str) -> bool {
    let path = path.trim_start_matches("./");
    if glob.starts_with('/') {
        return glob_matches(glob.as_bytes(), path.as_bytes());
    }
    let glob = glob.trim_start_matches("./");
    std::iter::once(path)
        .chain(path.match_indices('/').map(|(at, _)| &path[at + 1..]))
        .any(|tail| glob_matches(glob.as_bytes(), tail.as_bytes()))
}

fn glob_matches(glob: &[u8], path: &[u8]) -> bool {
    match glob {
        [] => path.is_empty(),
        [b'*', b'*', b'/', rest @ ..] => {
            glob_matches(rest, path)
                || path
                    .iter()
                    .position(|byte| *byte == b'/')
                    .is_some_and(|at| glob_matches(glob, &path[at + 1..]))
        }
        [b'*', b'*'] => true,
        [b'*', rest @ ..] => (0..=path.len())
            .take_while(|end| !path[..*end].contains(&b'/'))
            .any(|end| glob_matches(rest, &path[end..])),
        [b'?', rest @ ..] => {
            matches!(path.first(), Some(byte) if *byte != b'/') && glob_matches(rest, &path[1..])
        }
        [byte, rest @ ..] => path.first() == Some(byte) && glob_matches(rest, &path[1..]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_from_any_folder() {
        assert!(path_matches("src/**/*.rs", "/work/core/src/a/b.rs"));
        assert!(path_matches("src/**/*.rs", "src/b.rs"));
        assert!(path_matches("*.ts", "app/x.ts"));
        assert!(!path_matches("src/*.rs", "src/a/b.rs"));
        assert!(path_matches("/work/ide/**", "/work/ide/src/a.ts"));
        assert!(!path_matches("/work/ide/**", "/work/core/src/a.rs"));
        assert!(path_matches("a?.rs", "ab.rs"));
    }

    #[test]
    fn languages_follow_extensions() {
        let rust = vec!["rust".to_string()];
        assert!(language_matches(&rust, "src/lib.rs"));
        assert!(!language_matches(&rust, "src/app.ts"));
        assert!(language_matches(&["cobol".to_string()], "x.cbl"));
        assert!(language_matches(&[], "anything"));
    }
}
