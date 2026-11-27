pub mod allocator;
pub mod fs;
pub mod jail;
pub mod watcher;

pub use allocator::{ProjectDiskStats, ProjectWorkspace, ReconciliationReport};
pub use fs::{classify_serving_policy, list_dir_entries, read_text_preview, stat_entry};
pub use jail::{
    is_within_root, rel_path_within_root, resolve_existing_in_root, resolve_new_or_existing_in_root,
    validate_relative_path, MAX_REL_PATH_CHARS,
};
pub use watcher::ProjectWatcherHub;
