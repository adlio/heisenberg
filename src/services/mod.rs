//! Service implementations for Heisenberg

pub mod embed_registry;
pub mod health;
pub mod process;
pub mod proxy;

pub use health::HealthChecker;
pub use process::ProcessManager;
pub use proxy::ProxyService;
