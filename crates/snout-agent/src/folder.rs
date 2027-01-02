//! The folder a project keeps its own Snout files in.

use std::path::{Path, PathBuf};

/// A project's folder of Snout's, at its root.
pub const PROJECT_FOLDER: &str = ".snout";
/// What that folder was called before. A file that is only there is still
/// read, and the folder is as protected as the one that took its place.
pub const PROJECT_FOLDER_BEFORE: &str = ".agenkitty";

/// Where the project at `root` has `file`, a path in [`PROJECT_FOLDER`]: in
/// the folder's earlier name when it is only there. A folder that can't be
/// looked into counts as having it, so the read that follows says why.
pub fn project_file(root: &Path, file: &str) -> PathBuf {
    let now = root.join(PROJECT_FOLDER).join(file);
    let before = root.join(PROJECT_FOLDER_BEFORE).join(file);
    let absent = |path: &Path| matches!(path.try_exists(), Ok(false));
    if absent(&now) && !absent(&before) {
        before
    } else {
        now
    }
}
