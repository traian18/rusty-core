//! Case files on disk: `<root>/<id>/case.json` (the state), `case.md` (the
//! same, for people) and `evidence/E<n>.txt` (long outputs). The root gets a
//! `.gitignore` of `*`: investigations stay on this machine.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::Investigation;
use crate::render;

/// The longest evidence detail kept, in bytes; the rest is cut.
pub const MAX_DETAIL_BYTES: usize = 256 * 1024;

pub struct Store {
    root: PathBuf,
}

/// One line of [`Store::list`].
#[derive(Debug, Clone, serde::Serialize)]
pub struct Summary {
    pub id: String,
    pub title: String,
    pub status: String,
    pub phase: String,
    pub updated_at: String,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A new id from `date` and `title`, not yet used under the root.
    pub fn new_id(&self, date: &str, title: &str) -> String {
        let base = format!("{date}-{}", slug(title));
        let mut id = base.clone();
        let mut n = 2;
        while self.root.join(&id).exists() {
            id = format!("{base}-{n}");
            n += 1;
        }
        id
    }

    pub fn load(&self, id: &str) -> io::Result<Investigation> {
        let path = self.dir(id)?.join("case.json");
        let text = fs::read_to_string(path)?;
        serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Writes `case.json` and `case.md`, creating the folders as needed.
    pub fn save(&self, investigation: &Investigation) -> io::Result<()> {
        self.ensure_root()?;
        let dir = self.dir(&investigation.id)?;
        fs::create_dir_all(&dir)?;
        let json = serde_json::to_string_pretty(investigation)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(&dir.join("case.json"), &json)?;
        write_atomic(&dir.join("case.md"), &render::case_markdown(investigation))
    }

    /// Saves a long evidence output; returns its path relative to the case folder.
    pub fn save_detail(&self, id: &str, evidence_id: &str, detail: &str) -> io::Result<String> {
        let dir = self.dir(id)?.join("evidence");
        fs::create_dir_all(&dir)?;
        let name = format!("{evidence_id}.txt");
        write_atomic(&dir.join(&name), cut(detail, MAX_DETAIL_BYTES))?;
        Ok(format!("evidence/{name}"))
    }

    /// Every readable case, most recently updated first.
    pub fn list(&self) -> Vec<Summary> {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut found: Vec<Summary> = entries
            .flatten()
            .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
            .filter_map(|id| self.load(&id).ok())
            .map(|case| Summary {
                id: case.id,
                title: case.title,
                status: case.status.as_str().to_string(),
                phase: case.phase.as_str().to_string(),
                updated_at: case.updated_at,
            })
            .collect();
        found.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        found
    }

    /// The folder of case `id`; an id that is not a plain name is refused.
    fn dir(&self, id: &str) -> io::Result<PathBuf> {
        if !is_valid_id(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("not an investigation id: {id}"),
            ));
        }
        Ok(self.root.join(id))
    }

    fn ensure_root(&self) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        let ignore = self.root.join(".gitignore");
        if !ignore.exists() {
            fs::write(ignore, "# Investigations stay on this machine.\n*\n")?;
        }
        Ok(())
    }
}

/// Lowercase letters, digits and dashes only: never a path.
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 120
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn slug(title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "investigation".to_string()
    } else {
        slug.to_string()
    }
}

fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    fs::write(&temp, text)?;
    fs::rename(temp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_plain_names() {
        assert_eq!(
            slug("Login flow: who sets the cookie?"),
            "login-flow-who-sets-the-cookie"
        );
        assert_eq!(slug("   "), "investigation");
        assert!(is_valid_id(&format!("20261204-{}", slug("Ünïcode ✓ app"))));
    }

    #[test]
    fn ids_that_could_escape_the_root_are_refused() {
        for id in ["../x", "a/b", "", "-x", "A", "x y", ".."] {
            assert!(!is_valid_id(id), "{id}");
        }
    }
}
