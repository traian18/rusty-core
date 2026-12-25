//! Shared by this crate's tests.

use std::path::Path;
use std::time::{Duration, SystemTime};

/// Gives the unchanged tracked file `path` another time than the index
/// recorded, so a status or diff has something to refresh in the index.
pub(crate) fn make_index_stale(repo_root: &Path, path: &str) {
    let an_hour_ago = SystemTime::now() - Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(repo_root.join(path))
        .and_then(|file| file.set_modified(an_hour_ago))
        .expect("change the file's time");
}
