//! The starter approach guides, embedded so every host has them. Any folder
//! a session scans overrides one by giving a guide the same name.

use std::path::PathBuf;

use crate::error::SkillError;
use crate::skill::{Skill, SkillSource};

/// Where bundled guides say they live. Never read: bundled skills have no
/// folder on disk and no bundled files.
pub const BUNDLED_DIR: &str = "<bundled>";

macro_rules! guide {
    ($name:literal) => {
        (
            $name,
            include_str!(concat!("../bundled/", $name, "/SKILL.md")),
        )
    };
}

/// Each guide's folder name and `SKILL.md` text.
const GUIDES: &[(&str, &str)] = &[
    guide!("debug-failing-check"),
    guide!("investigate-runtime-bug"),
    guide!("architecture-decision"),
    guide!("split-long-function"),
    guide!("refactor-safely"),
    guide!("test-existing-code"),
    guide!("read-unfamiliar-code"),
    guide!("investigate-performance"),
    guide!("trace-behaviour"),
    guide!("binary-triage"),
    guide!("refute-hypothesis"),
];

/// The bundled guides, parsed. A guide that fails to parse is a bug in this
/// crate; the tests check every one.
pub fn skills() -> Vec<Result<Skill, SkillError>> {
    GUIDES
        .iter()
        .map(|(name, text)| {
            Skill::from_text(
                text,
                PathBuf::from(BUNDLED_DIR).join(name),
                SkillSource::Bundled,
            )
        })
        .collect()
}
