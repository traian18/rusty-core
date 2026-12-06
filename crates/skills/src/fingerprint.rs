//! A cheap summary of the skill folders, so a host can rediscover the
//! catalog only when something changed between runs.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::catalog::SkillsConfig;
use crate::skill::SKILL_FILE;

/// Hashes the path, size and modification time of every `SKILL.md` one
/// level under each scanned folder, plus the settings that change what is
/// discovered. Equal values mean a rediscovery would find the same catalog.
/// Only meaningful within one process.
pub async fn fingerprint(config: &SkillsConfig) -> u64 {
    let mut hasher = DefaultHasher::new();
    config.include_bundled.hash(&mut hasher);
    config.languages.hash(&mut hasher);
    for root in config.scanned_roots() {
        root.hash(&mut hasher);
        hash_root(&root, &mut hasher).await;
    }
    hasher.finish()
}

async fn hash_root(root: &Path, hasher: &mut DefaultHasher) {
    let Ok(mut entries) = tokio::fs::read_dir(root).await else {
        // Absent and unreadable folders hash as empty; a folder appearing
        // later changes the value.
        0u8.hash(hasher);
        return;
    };
    let mut files = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path().join(SKILL_FILE);
        if let Ok(metadata) = tokio::fs::metadata(&path).await {
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            files.push((path, metadata.len(), modified));
        }
    }
    // Directory order is not stable across platforms.
    files.sort();
    files.hash(hasher);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skill::SkillSource;

    async fn write(root: &Path, name: &str, body: &str) {
        let dir = root.join(name);
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(
            dir.join(SKILL_FILE),
            format!("---\nname: {name}\ndescription: d\n---\n{body}\n"),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn changes_when_a_guide_is_added_or_edited() {
        let temp = tempfile::TempDir::new().unwrap();
        let config = SkillsConfig::new()
            .include_user_dir(false)
            .layer(temp.path(), SkillSource::Workspace);
        let empty = fingerprint(&config).await;
        assert_eq!(empty, fingerprint(&config).await);

        write(temp.path(), "one", "first").await;
        let one = fingerprint(&config).await;
        assert_ne!(empty, one);

        write(temp.path(), "one", "a longer body than before").await;
        assert_ne!(one, fingerprint(&config).await);
    }
}
