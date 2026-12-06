//! Layered discovery: precedence, sources, repository scope and problems.

use std::path::{Path, PathBuf};

use rusty_protocol::skills::{SkillLayerSource, SkillLayerSpec, SkillsSpec};
use rusty_skills::{SkillCatalog, SkillError, SkillSource, SkillsConfig, SKILL_FILE};
use tempfile::TempDir;

async fn write_guide(root: &Path, name: &str, extra: &str) {
    let dir = root.join(name);
    tokio::fs::create_dir_all(&dir).await.unwrap();
    tokio::fs::write(
        dir.join(SKILL_FILE),
        format!("---\nname: {name}\ndescription: use when {name}\nkind: approach\n{extra}---\nFrom {}\n", root.display()),
    )
    .await
    .unwrap();
}

fn config() -> SkillsConfig {
    SkillsConfig::new().include_user_dir(false)
}

#[tokio::test]
async fn later_layers_override_earlier_ones_and_keep_their_source() {
    let user = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let repository = TempDir::new().unwrap();
    for root in [user.path(), workspace.path(), repository.path()] {
        write_guide(root, "shared", "").await;
    }
    write_guide(user.path(), "only-user", "").await;

    let config = config()
        .layer(user.path(), SkillSource::User)
        .layer(workspace.path(), SkillSource::Workspace)
        .layer(repository.path(), SkillSource::Repository);
    let (catalog, errors) = SkillCatalog::discover(&config).await;
    assert!(errors.is_empty(), "{errors:?}");

    let shared = catalog.get("shared").unwrap();
    assert_eq!(shared.source, SkillSource::Repository);
    assert!(shared
        .instructions
        .contains(&repository.path().display().to_string()));
    assert_eq!(catalog.get("only-user").unwrap().source, SkillSource::User);
}

#[tokio::test]
async fn repository_guides_are_scoped_to_their_repository() {
    let temp = TempDir::new().unwrap();
    let repo = temp.path().join("rusty-ide");
    let root = repo.join(".rusty").join("skills");
    write_guide(&root, "ide-only", "").await;

    let (catalog, _) =
        SkillCatalog::discover(&config().layer(&root, SkillSource::Repository)).await;
    assert_eq!(catalog.get("ide-only").unwrap().repository, Some(repo));
}

#[tokio::test]
async fn two_repositories_with_one_guide_is_a_problem_and_the_later_wins() {
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    write_guide(first.path(), "clash", "").await;
    write_guide(second.path(), "clash", "").await;

    let (catalog, errors) = SkillCatalog::discover(
        &config()
            .layer(first.path(), SkillSource::Repository)
            .layer(second.path(), SkillSource::Repository),
    )
    .await;
    assert!(catalog.get("clash").unwrap().dir.starts_with(second.path()));
    assert!(matches!(
        errors.as_slice(),
        [SkillError::DuplicateRepositoryGuide { name, .. }] if name == "clash"
    ));
}

#[tokio::test]
async fn a_malformed_guide_is_reported_as_data_and_the_rest_load() {
    let temp = TempDir::new().unwrap();
    write_guide(temp.path(), "good", "").await;
    write_guide(temp.path(), "bad", "triggers: [whenever]\n").await;

    let (catalog, errors) =
        SkillCatalog::discover(&config().layer(temp.path(), SkillSource::Workspace)).await;
    assert!(catalog.get("good").is_some());
    assert!(catalog.get("bad").is_none());
    let problems: Vec<_> = errors.iter().map(SkillError::to_problem).collect();
    assert_eq!(problems.len(), 1);
    assert!(problems[0].path.ends_with("bad/SKILL.md"), "{problems:?}");
    assert!(problems[0].reason.contains("triggers"), "{problems:?}");
}

#[tokio::test]
async fn unknown_front_matter_fields_are_ignored() {
    let temp = TempDir::new().unwrap();
    write_guide(temp.path(), "future", "colour: blue\n").await;
    let (catalog, errors) =
        SkillCatalog::discover(&config().layer(temp.path(), SkillSource::Workspace)).await;
    assert!(errors.is_empty());
    assert!(catalog.get("future").unwrap().approach.is_some());
}

#[test]
fn a_wire_spec_maps_layers_and_languages() {
    let spec = SkillsSpec {
        include_user_dir: false,
        include_workspace_dir: false,
        roots: Vec::new(),
        include_bundled: true,
        layers: vec![SkillLayerSpec {
            path: PathBuf::from("/repo/.rusty/skills"),
            source: SkillLayerSource::Repository,
        }],
        languages: vec![" Rust ".into()],
    };
    let config = SkillsConfig::from_spec(spec, Path::new("/workspace"));
    assert!(config.include_bundled);
    assert!(config.workspace_root.is_none());
    assert_eq!(
        config.layers,
        vec![(
            PathBuf::from("/repo/.rusty/skills"),
            SkillSource::Repository
        )]
    );
    assert_eq!(config.languages, vec!["rust"]);
}
