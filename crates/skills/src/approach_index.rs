//! A run's view of the approach guides: which are in scope for the session's
//! languages, the [`ApproachIndex`] the agent core decides deliveries from,
//! and the capped catalog section the model sees.

use rusty_protocol::approaches::{ApproachGuide, ApproachIndex, ApproachSettings};

use crate::approach::ApproachMeta;
use crate::catalog::SkillCatalog;
use crate::skill::Skill;

/// The most the approach guides may cost a run that gets no delivery, in
/// tokens: the "Approach guides" section plus the approach tool definitions.
pub const CATALOG_TOKEN_CAP: usize = 1_500;
/// The room kept in [`CATALOG_TOKEN_CAP`] for the `approach_load` and
/// `approach_find` definitions (265 tokens measured; a test keeps them within it).
pub const APPROACH_TOOLS_TOKENS: usize = 280;
/// Characters per token for the estimates here (the same rough rule the
/// context crate uses).
const CHARS_PER_TOKEN: usize = 4;

/// Approximate tokens of `text`.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(CHARS_PER_TOKEN)
}

/// A stable hash of a guide body (FNV-1a, hex), equal across processes so
/// outcomes recorded today compare with tomorrow's.
pub fn body_hash(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Whether a guide applies to a session with these languages: it names
/// none, the session names none, or they share one.
fn in_scope(meta: &ApproachMeta, languages: &[String]) -> bool {
    meta.languages.is_empty()
        || languages.is_empty()
        || meta
            .languages
            .iter()
            .any(|language| languages.contains(language))
}

/// The in-scope approach guides, highest priority first, then by id.
fn guides(catalog: &SkillCatalog) -> Vec<(&Skill, &ApproachMeta)> {
    let mut guides: Vec<_> = catalog
        .iter()
        .filter_map(|skill| skill.approach.as_ref().map(|meta| (skill, meta)))
        .filter(|(_, meta)| in_scope(meta, catalog.languages()))
        .collect();
    guides.sort_by(|(a, a_meta), (b, b_meta)| {
        b_meta
            .priority
            .cmp(&a_meta.priority)
            .then_with(|| a.name.cmp(&b.name))
    });
    guides
}

/// The run's index of in-scope guides, with the host's settings.
pub fn approach_index(catalog: &SkillCatalog, settings: ApproachSettings) -> ApproachIndex {
    ApproachIndex {
        guides: guides(catalog)
            .into_iter()
            .map(|(skill, meta)| to_guide(skill, meta))
            .collect(),
        settings,
    }
}

fn to_guide(skill: &Skill, meta: &ApproachMeta) -> ApproachGuide {
    let mut paths = meta.paths.clone();
    // A repository's guide applies to that repository's files only.
    if let Some(repository) = &skill.repository {
        paths.push(format!("{}/**", repository.display()));
    }
    ApproachGuide {
        id: skill.name.clone(),
        version: meta.version,
        title: meta.title.clone(),
        use_when: skill.description.trim().to_string(),
        triggers: meta.triggers.clone(),
        languages: meta.languages.clone(),
        paths,
        priority: meta.priority,
        source: skill.source.to_approach_source(),
        body: skill.instructions.clone(),
        tokens: u32::try_from(estimate_tokens(&skill.instructions)).unwrap_or(u32::MAX),
        hash: body_hash(&skill.instructions),
    }
}

/// The "Approach guides" section of the system prompt: id and "use when"
/// per in-scope guide, highest priority first, within
/// [`CATALOG_TOKEN_CAP`] less [`APPROACH_TOOLS_TOKENS`]. Guides that do not fit are counted and left to
/// `approach_find`. Empty when there are no guides.
pub fn approach_catalog_prompt(catalog: &SkillCatalog) -> String {
    let guides = guides(catalog);
    if guides.is_empty() {
        return String::new();
    }
    let mut prompt = String::from(
        "# Approach guides\n\n\
         Each entry is a short guide on how to approach one kind of problem. Check this list \
         when you start a task and again when an attempt fails or you change method: if an \
         entry matches, call `approach_load` with its id and follow it before you go on. Call \
         `approach_find` with a sentence describing your situation to search every guide. \
         Some guides are given to you when the request or the run shows the problem they \
         cover; those need no loading.\n\n",
    );
    // Room for the tool definitions and the "more guides" line, which is short.
    let budget = CATALOG_TOKEN_CAP.saturating_sub(APPROACH_TOOLS_TOKENS + 20);
    let mut left_out = 0usize;
    for (skill, _) in &guides {
        let line = format!("- `{}`: {}\n", skill.name, skill.description.trim());
        if left_out > 0 || estimate_tokens(&prompt) + estimate_tokens(&line) > budget {
            left_out += 1;
            continue;
        }
        prompt.push_str(&line);
    }
    if left_out > 0 {
        prompt.push_str(&format!(
            "- {left_out} more guides are not listed: use `approach_find`.\n"
        ));
    }
    prompt
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::skill::SkillSource;

    fn guide(name: &str, priority: i32, languages: &[&str], description: &str) -> Skill {
        Skill {
            name: name.into(),
            description: description.into(),
            instructions: format!("Body of {name}."),
            allowed_tools: Vec::new(),
            dir: PathBuf::from("/g").join(name),
            source: SkillSource::Workspace,
            approach: Some(ApproachMeta {
                title: name.into(),
                triggers: Vec::new(),
                languages: languages.iter().map(|l| l.to_string()).collect(),
                paths: Vec::new(),
                priority,
                version: 2,
            }),
            repository: None,
        }
    }

    fn plain(name: &str) -> Skill {
        Skill {
            approach: None,
            ..guide(name, 0, &[], "a plain skill")
        }
    }

    #[test]
    fn scope_follows_the_session_languages() {
        let catalog = SkillCatalog::from_skills([
            guide("any", 50, &[], "d"),
            guide("rusty", 50, &["rust"], "d"),
            guide("pythonic", 50, &["python"], "d"),
        ])
        .with_languages(vec!["rust".into()]);
        let ids: Vec<_> = approach_index(&catalog, ApproachSettings::default())
            .guides
            .into_iter()
            .map(|guide| guide.id)
            .collect();
        assert_eq!(ids, vec!["any", "rusty"]);

        let unknown = SkillCatalog::from_skills([guide("pythonic", 50, &["python"], "d")]);
        assert_eq!(
            approach_index(&unknown, ApproachSettings::default())
                .guides
                .len(),
            1
        );
    }

    #[test]
    fn the_index_carries_body_size_hash_and_repository_scope() {
        let mut skill = guide("repo-guide", 50, &[], "d");
        skill.repository = Some(PathBuf::from("/work/rusty-ide"));
        skill.source = SkillSource::Repository;
        let index = approach_index(
            &SkillCatalog::from_skills([skill]),
            ApproachSettings::default(),
        );
        let guide = &index.guides[0];
        assert_eq!(guide.body, "Body of repo-guide.");
        assert_eq!(guide.tokens, 5);
        assert_eq!(guide.hash, body_hash("Body of repo-guide."));
        assert_eq!(guide.paths, vec!["/work/rusty-ide/**"]);
        assert_eq!(guide.version, 2);
    }

    #[test]
    fn hashes_are_stable_and_distinct() {
        assert_eq!(body_hash("abc"), body_hash("abc"));
        assert_ne!(body_hash("abc"), body_hash("abd"));
        assert_eq!(body_hash("").len(), 16);
    }

    #[test]
    fn the_section_lists_guides_by_priority_without_bodies() {
        let catalog = SkillCatalog::from_skills([
            guide("low", 10, &[], "use when low"),
            guide("high", 90, &[], "use when high"),
            plain("pdf-report"),
        ]);
        let prompt = approach_catalog_prompt(&catalog);
        let high = prompt.find("`high`").unwrap();
        let low = prompt.find("`low`").unwrap();
        assert!(high < low);
        assert!(!prompt.contains("Body of"));
        assert!(!prompt.contains("pdf-report"));
        assert!(catalog.catalog_prompt().contains("pdf-report"));
        assert!(!catalog.catalog_prompt().contains("`high`"));
    }

    #[test]
    fn the_section_is_capped_and_counts_the_rest() {
        let long = "x".repeat(400);
        let catalog = SkillCatalog::from_skills(
            (0..50).map(|i| guide(&format!("guide-{i:02}"), 50, &[], &long)),
        );
        let prompt = approach_catalog_prompt(&catalog);
        assert!(
            estimate_tokens(&prompt) + APPROACH_TOOLS_TOKENS <= CATALOG_TOKEN_CAP,
            "{}",
            estimate_tokens(&prompt)
        );
        assert!(prompt.contains("more guides are not listed: use `approach_find`"));
    }

    #[test]
    fn fifty_short_guides_fit_in_the_cap() {
        let catalog = SkillCatalog::from_skills((0..50).map(|i| {
            guide(
                &format!("guide-{i:02}"),
                50,
                &[],
                "A test or build keeps failing after a fix",
            )
        }));
        let prompt = approach_catalog_prompt(&catalog);
        assert!(!prompt.contains("more guides"));
        assert!(estimate_tokens(&prompt) < CATALOG_TOKEN_CAP);
    }

    #[test]
    fn no_guides_means_no_section() {
        assert!(
            approach_catalog_prompt(&SkillCatalog::from_skills([plain("pdf-report")])).is_empty()
        );
        assert!(approach_catalog_prompt(&SkillCatalog::default()).is_empty());
    }
}
