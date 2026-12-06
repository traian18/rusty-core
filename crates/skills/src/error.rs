use std::path::PathBuf;

/// Everything that can go wrong loading or reading a skill.
///
/// Most of these are *per-skill* and non-fatal: [`SkillCatalog::discover`]
/// collects them and keeps going rather than failing session start, so one
/// malformed `SKILL.md` costs its author that skill and nothing else. Only
/// an explicitly configured root that cannot be read is worth surfacing to
/// the caller as a hard error.
///
/// [`SkillCatalog::discover`]: crate::SkillCatalog::discover
#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("{path}: no `---` frontmatter block")]
    MissingFrontmatter { path: PathBuf },

    #[error("{path}: frontmatter is missing required field `{field}`")]
    MissingField { path: PathBuf, field: &'static str },

    #[error(
        "{path}: frontmatter declares name {declared:?} but the directory is named {directory:?}"
    )]
    NameMismatch {
        path: PathBuf,
        declared: String,
        directory: String,
    },

    #[error(
        "{path}: skill name {name:?} must be lowercase letters, digits, and hyphens (a-z, 0-9, -)"
    )]
    InvalidName { path: PathBuf, name: String },

    #[error("{path}: frontmatter field `{field}` is invalid: {reason}")]
    InvalidField {
        path: PathBuf,
        field: &'static str,
        reason: String,
    },

    #[error("{dropped}: guide {name:?} is also defined by another repository ({kept}); that one is used")]
    DuplicateRepositoryGuide {
        name: String,
        kept: PathBuf,
        dropped: PathBuf,
    },

    #[error("unknown skill {0:?}")]
    UnknownSkill(String),

    #[error("skill {skill:?}: path {requested:?} escapes the skill directory")]
    PathEscape { skill: String, requested: String },

    #[error("skill {skill:?} has no file at {requested:?}")]
    NoSuchFile { skill: String, requested: String },
}

impl SkillError {
    /// The file or folder the problem is about, when there is one.
    pub fn path(&self) -> Option<&std::path::Path> {
        match self {
            Self::Io { path, .. }
            | Self::MissingFrontmatter { path }
            | Self::MissingField { path, .. }
            | Self::NameMismatch { path, .. }
            | Self::InvalidName { path, .. }
            | Self::InvalidField { path, .. } => Some(path),
            Self::DuplicateRepositoryGuide { dropped, .. } => Some(dropped),
            Self::UnknownSkill(_) | Self::PathEscape { .. } | Self::NoSuchFile { .. } => None,
        }
    }

    /// The problem as data a client can list (path and reason).
    pub fn to_problem(&self) -> rusty_protocol::approaches::CatalogProblem {
        rusty_protocol::approaches::CatalogProblem {
            path: self
                .path()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
            reason: self.to_string(),
        }
    }

    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}
