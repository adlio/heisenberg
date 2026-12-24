//! Health checking for development servers

use crate::error::HeisenbergError;
use std::time::Duration;
use tokio::time::timeout;
#[cfg(feature = "logging")]
use tracing::{debug, info};

/// Health checker for development servers
pub struct HealthChecker {
    target_url: String,
    client: reqwest::Client,
    poll_interval: Duration,
}

impl HealthChecker {
    /// Create a new health checker
    pub fn new(target_url: String) -> Self {
        Self {
            target_url,
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
            poll_interval: Duration::from_millis(500),
        }
    }

    /// Set how often `wait_for_healthy` checks the server
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    /// Check if the target server is healthy
    pub async fn is_healthy(&self) -> bool {
        self.check_health().await.is_ok()
    }

    /// Perform a health check
    pub async fn check_health(&self) -> Result<(), HeisenbergError> {
        let health_check = async {
            let response = self.client.get(&self.target_url).send().await?;

            if response.status().is_success() || response.status().is_client_error() {
                // Any response (even 404) means the server is running
                Ok(())
            } else {
                Err(HeisenbergError::health_check(
                    format!("Health check failed with status: {}", response.status()),
                    "• The dev server is running but returned an error\n• Check the dev server logs for issues\n• Verify the dev server URL is correct\n• Some servers return 404 for the root path - this is usually fine"
                ))
            }
        };

        // Timeout the health check
        timeout(Duration::from_secs(3), health_check)
            .await
            .map_err(|_| HeisenbergError::health_check(
                "Health check timed out",
                "• The dev server may be starting up slowly\n• Check if the dev server process is running\n• Verify the dev server URL and port\n• Some servers take longer to start - consider increasing timeout"
            ))?
    }

    /// Wait for the server to become healthy
    pub async fn wait_for_healthy(&self, max_wait: Duration) -> Result<(), HeisenbergError> {
        #[cfg(feature = "logging")]
        debug!(
            target_url = %self.target_url,
            max_wait = ?max_wait,
            "Waiting for dev server to become healthy"
        );

        let start = std::time::Instant::now();

        while start.elapsed() < max_wait {
            if self.is_healthy().await {
                #[cfg(feature = "logging")]
                info!(
                    target_url = %self.target_url,
                    elapsed = ?start.elapsed(),
                    "Dev server is healthy"
                );
                return Ok(());
            }

            tokio::time::sleep(self.poll_interval).await;
        }

        let help_msg = format!("• Check if the dev server process is actually running\n• Look for error messages in the terminal output above\n• Verify the dev command in package.json is correct\n• Try running 'npm run dev' manually in {} to see errors\n• Some servers need more time - SvelteKit typically takes 5-10 seconds", 
            std::env::current_dir().unwrap_or_default().display());

        Err(HeisenbergError::health_check(
            format!(
                "Dev server at {} did not start within {:?}",
                self.target_url, max_wait
            ),
            &help_msg,
        ))
    }
}
