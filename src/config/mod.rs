//! Configuration file support

/// TOML configuration structures
pub mod toml_config;

pub use toml_config::{BackendConfig, HeisenbergConfig, SpaConfig, SpaConfigOrArray};
