//! Approach guide metadata: what makes a skill an approach guide (`kind:
//! approach`) and the fields only guides carry.
//!
//! A guide's `description` is its "use when" line, so the catalog and the
//! model read it the same way they read any skill's description.

use std::path::Path;

use rusty_protocol::approaches::ApproachTrigger;

use crate::error::SkillError;
use crate::frontmatter::Document;

/// The `kind` value that makes a skill an approach guide.
pub const APPROACH_KIND: &str = "approach";
/// Priority when a guide names none.
pub const DEFAULT_PRIORITY: i32 = 50;

/// The fields an approach guide adds to a skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApproachMeta {
    pub title: String,
    pub triggers: Vec<ApproachTrigger>,
    /// Lowercase language names; empty means any.
    pub languages: Vec<String>,
    /// File globs; empty means any.
    pub paths: Vec<String>,
    /// Higher wins when several guides match one moment.
    pub priority: i32,
    pub version: u32,
}

/// Reads the approach fields of a parsed `SKILL.md`, or `None` when it is
/// not an approach guide. A guide with a malformed trigger, priority or
/// version is an error, so its author hears about it instead of the guide
/// quietly never firing.
pub(crate) fn parse(
    document: &Document,
    name: &str,
    path: &Path,
) -> Result<Option<ApproachMeta>, SkillError> {
    if document.scalar("kind").map(str::trim) != Some(APPROACH_KIND) {
        return Ok(None);
    }
    let invalid = |field: &'static str, reason: String| SkillError::InvalidField {
        path: path.to_path_buf(),
        field,
        reason,
    };

    let triggers = document
        .list("triggers")
        .into_iter()
        .filter(|text| !text.trim().is_empty())
        .map(|text| {
            text.parse::<ApproachTrigger>()
                .map_err(|error| invalid("triggers", error.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let priority = match document.scalar("priority").map(str::trim) {
        None | Some("") => DEFAULT_PRIORITY,
        Some(text) => text
            .parse()
            .map_err(|_| invalid("priority", format!("{text:?} is not a whole number")))?,
    };
    let version = match document.scalar("version").map(str::trim) {
        None | Some("") => 1,
        Some(text) => text
            .parse::<u32>()
            .ok()
            .filter(|version| *version > 0)
            .ok_or_else(|| {
                invalid(
                    "version",
                    format!("{text:?} is not a positive whole number"),
                )
            })?,
    };

    let title = document
        .scalar("title")
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| title_from_name(name));

    Ok(Some(ApproachMeta {
        title,
        triggers,
        languages: lowercase_list(document.list("languages")),
        paths: document
            .list("paths")
            .into_iter()
            .map(|path| path.trim().to_string())
            .filter(|path| !path.is_empty())
            .collect(),
        priority,
        version,
    }))
}

fn lowercase_list(items: Vec<String>) -> Vec<String> {
    items
        .into_iter()
        .map(|item| item.trim().to_lowercase())
        .filter(|item| !item.is_empty())
        .collect()
}

/// `split-long-function` becomes `Split long function`.
fn title_from_name(name: &str) -> String {
    let words = name.replace('-', " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontmatter;

    fn meta(front: &str) -> Result<Option<ApproachMeta>, SkillError> {
        let text = format!("---\nname: a-guide\ndescription: d\n{front}---\nbody\n");
        let document = frontmatter::parse(&text).expect("front matter");
        parse(&document, "a-guide", Path::new("/g/a-guide/SKILL.md"))
    }

    #[test]
    fn a_plain_skill_has_no_approach_fields() {
        assert_eq!(meta("").unwrap(), None);
        assert_eq!(meta("kind: workflow\n").unwrap(), None);
    }

    #[test]
    fn defaults_fill_missing_fields() {
        let meta = meta("kind: approach\n").unwrap().unwrap();
        assert_eq!(meta.title, "A guide");
        assert_eq!(meta.priority, DEFAULT_PRIORITY);
        assert_eq!(meta.version, 1);
        assert!(meta.triggers.is_empty() && meta.languages.is_empty() && meta.paths.is_empty());
    }

    #[test]
    fn all_fields_parse() {
        let meta = meta(
            "kind: approach\ntitle: Split it\ntriggers: [signal:edits_of_one_file, guideline:limits]\n\
             languages:\n  - Rust\n  - TypeScript\npaths: [src/**]\npriority: 70\nversion: 4\n",
        )
        .unwrap()
        .unwrap();
        assert_eq!(meta.title, "Split it");
        assert_eq!(
            meta.triggers,
            vec![
                ApproachTrigger::Signal("edits_of_one_file".into()),
                ApproachTrigger::Guideline("limits".into()),
            ]
        );
        assert_eq!(meta.languages, vec!["rust", "typescript"]);
        assert_eq!(meta.paths, vec!["src/**"]);
        assert_eq!((meta.priority, meta.version), (70, 4));
    }

    #[test]
    fn malformed_fields_name_the_field() {
        for (front, field) in [
            ("kind: approach\ntriggers: [step:plan]\n", "triggers"),
            ("kind: approach\npriority: high\n", "priority"),
            ("kind: approach\nversion: 0\n", "version"),
        ] {
            match meta(front) {
                Err(SkillError::InvalidField { field: got, .. }) => assert_eq!(got, field),
                other => panic!("{front}: {other:?}"),
            }
        }
    }
}
