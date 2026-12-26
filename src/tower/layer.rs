//! Tower layer implementation

use crate::core::config::Heisenberg;
use crate::core::mode::Mode;
use crate::services::process::ProcessManager;
use crate::tower::service::HeisenbergService;
use std::sync::{Arc, Mutex, Weak};
use tower_layer::Layer;

/// Tower layer for Heisenberg dual-mode serving
#[derive(Clone)]
pub struct HeisenbergLayer {
    config: Heisenberg,
    process_manager: Option<Arc<ProcessManager>>,
}

impl std::fmt::Debug for HeisenbergLayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeisenbergLayer")
            .field("config", &self.config)
            .field(
                "process_manager",
                &self.process_manager.as_ref().map(|_| "ProcessManager"),
            )
            .finish()
    }
}

impl HeisenbergLayer {
    /// Create a new Heisenberg layer
    ///
    /// In proxy mode, this starts dev servers synchronously before returning.
    /// This ensures dev servers are ready before the Rust server binds its port.
    pub fn new(config: Heisenberg) -> Self {
        let process_manager = (config.mode() == Mode::Proxy
            && std::env::var("HEISENBERG_SKIP_DEV_SERVER").is_err())
        .then(|| start_dev_servers(&config));

        Self {
            config,
            process_manager,
        }
    }
}

/// Start the dev servers that aren't already running for this process
///
/// Layers share one `ProcessManager` so each dev server only starts once. The
/// global reference is weak: when the last layer and service are dropped, the
/// manager is dropped too and stops its dev servers.
fn start_dev_servers(config: &Heisenberg) -> Arc<ProcessManager> {
    static SHARED: Mutex<Weak<ProcessManager>> = Mutex::new(Weak::new());

    let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    let pm = shared.upgrade().unwrap_or_else(|| {
        let pm = Arc::new(ProcessManager::with_settings(config.global_settings()));
        *shared = Arc::downgrade(&pm);
        pm
    });

    // Block on a separate thread, since we may already be inside a runtime
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async {
                for route in config.routes() {
                    if pm.has_started(&route.dev_proxy_url) {
                        continue;
                    }
                    if let Err(e) = pm
                        .start_process(
                            &route.dev_proxy_url,
                            &route.dev_command,
                            &route.working_dir,
                            &route.dev_proxy_url,
                            route.open_browser,
                        )
                        .await
                    {
                        eprintln!("❌ Failed to start dev server: {}", e);
                        eprintln!("   This will cause proxy requests to fail.");
                        eprintln!("   Check the error above and fix the configuration.");
                        // exit() skips destructors, so stop the dev servers here
                        let _ = pm.stop_all_processes();
                        std::process::exit(1);
                    }
                }
            });
        });
    });

    pm
}

impl<S> Layer<S> for HeisenbergLayer {
    type Service = HeisenbergService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        HeisenbergService::new(inner, self.config.clone(), self.process_manager.clone())
            .expect("Failed to create HeisenbergService with router")
    }
}
