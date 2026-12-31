//! Utility functions for Heisenberg

pub mod browser;
pub mod command;
pub mod mime;
pub mod package_json;
pub mod paths;
pub mod process_tree;
/// Graceful shutdown utilities
pub mod shutdown;

pub use browser::open_browser;
pub use command::{command, shell_command};
pub use package_json::{
    infer_from_build_dir, infer_from_working_dir, infer_output_dir, InferredConfig, PackageJson,
    PackageManager,
};
pub use process_tree::kill_process_tree;
pub use shutdown::shutdown_signal;
