//! Internal configuration schema and bounded project discovery for Heisenberg.
//!
//! End users should import configuration types via `heisenberg::config` rather
//! than depending on this crate directly.

#![warn(missing_docs)]

pub mod discovery;
pub mod package_manager;
pub mod schema;

pub use discovery::{
    discover_all_spa_dirs, discover_backend, discover_sibling_spa_dir, discover_spa_dir,
    find_config_file, find_repo_root, rebase_relative_path, same_relative_path, BackendTarget,
    DiscoveryOutcome, MAX_ANCESTOR_DEPTH, MAX_SUBDIR_SCAN, MAX_WORKSPACE_MEMBERS,
};
pub use package_manager::{
    default_output_subdir, find_output_subdir, infer_output_dir, PackageManager,
};
pub use schema::{BackendConfig, HeisenbergConfig, SpaConfig, SpaConfigOrArray};
