//! The starter guides: every one parses, stays within its size, has the
//! sections a guide needs, and only uses triggers that exist.

use rusty_protocol::approaches::ApproachTrigger;
use rusty_skills::bundled;
use rusty_skills::{SkillCatalog, SkillSource, SkillsConfig};
use rusty_supervision::SignalKind;

const SECTIONS: [&str; 5] = [
    "## When it applies",
    "## Steps",
    "## Stop or escalate",
    "## Anti-patterns",
    "## What to report",
];

/// The guideline rule ids a bundled guide may name: `limits` is the one id
/// every project's size and complexity limits share.
const KNOWN_RULES: [&str; 1] = ["limits"];

fn tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

#[test]
fn every_bundled_guide_is_a_valid_approach_guide() {
    let guides: Vec<_> = bundled::skills()
        .into_iter()
        .map(|result| result.expect("bundled guide parses"))
        .collect();
    assert_eq!(guides.len(), 11);

    for guide in &guides {
        let meta = guide
            .approach
            .as_ref()
            .unwrap_or_else(|| panic!("{} is not kind: approach", guide.name));
        assert_eq!(guide.source, SkillSource::Bundled);
        let size = tokens(&guide.instructions);
        assert!(
            (300..=800).contains(&size),
            "{} is {size} tokens",
            guide.name
        );
        for section in SECTIONS {
            assert!(
                guide.instructions.contains(section),
                "{} lacks {section}",
                guide.name
            );
        }
        for trigger in &meta.triggers {
            match trigger {
                ApproachTrigger::Signal(name) => assert!(
                    SignalKind::from_name(name).is_some(),
                    "{}: unknown signal {name}",
                    guide.name
                ),
                ApproachTrigger::Guideline(rule) => assert!(
                    KNOWN_RULES.contains(&rule.as_str()),
                    "{}: unknown guideline rule {rule}",
                    guide.name
                ),
                ApproachTrigger::Task(phrase) => assert!(
                    !phrase.trim().is_empty() && phrase == &phrase.to_lowercase(),
                    "{}: task phrase `{phrase}` must be lowercase words",
                    guide.name
                ),
            }
        }
    }
}

/// Every bundled guide can be reached from the request that starts a run,
/// not only from a monitor signal: guides that only waited for a signal
/// were almost never delivered (exxora runs, 2026-12).
#[test]
fn every_bundled_guide_has_task_phrases() {
    for skill in bundled::skills() {
        let skill = skill.expect("bundled guide parses");
        let meta = skill.approach.as_ref().expect("kind: approach");
        assert!(
            meta.triggers
                .iter()
                .any(|trigger| matches!(trigger, ApproachTrigger::Task(_))),
            "{} has no task: trigger",
            skill.name
        );
    }
}

#[test]
fn the_starter_set_covers_the_required_problems() {
    let names: Vec<String> = bundled::skills()
        .into_iter()
        .map(|skill| skill.unwrap().name)
        .collect();
    for name in [
        "debug-failing-check",
        "investigate-runtime-bug",
        "architecture-decision",
        "split-long-function",
        "refactor-safely",
        "test-existing-code",
        "read-unfamiliar-code",
        "investigate-performance",
    ] {
        assert!(names.iter().any(|found| found == name), "missing {name}");
    }
}

#[tokio::test]
async fn bundled_guides_load_only_when_asked_and_folders_override_them() {
    let config = SkillsConfig::new().include_user_dir(false);
    let (catalog, _) = SkillCatalog::discover(&config).await;
    assert!(catalog.get("debug-failing-check").is_none());

    let temp = tempfile::TempDir::new().unwrap();
    let dir = temp.path().join("debug-failing-check");
    tokio::fs::create_dir_all(&dir).await.unwrap();
    tokio::fs::write(
        dir.join("SKILL.md"),
        "---\nname: debug-failing-check\ndescription: ours\nkind: approach\n---\nOur own way.\n",
    )
    .await
    .unwrap();
    let config = config
        .include_bundled(true)
        .layer(temp.path(), SkillSource::Workspace);
    let (catalog, errors) = SkillCatalog::discover(&config).await;
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        catalog.get("debug-failing-check").unwrap().source,
        SkillSource::Workspace
    );
    assert_eq!(
        catalog.get("refactor-safely").unwrap().source,
        SkillSource::Bundled
    );
    let refactor = catalog.get("refactor-safely").unwrap();
    assert!(refactor.bundled_files().await.unwrap().is_empty());
}
