use std::time::Duration;

use tokio::sync::oneshot;

use super::super::discovery::DiscoveryResponderHandle;

/// Result of attempting to bind to an IP address
#[derive(Debug, Clone, serde::Serialize)]
pub struct BindingResult {
    /// The IP address we attempted to bind to
    pub ip: String,
    /// Whether the binding was successful
    pub success: bool,
    /// Error message if binding failed
    pub error: Option<String>,
}

/// Handle to a running server, used to stop it
pub struct ServerHandle {
    pub(super) stream_shutdown: tokio_util::sync::CancellationToken,
    pub(super) tls_fingerprint: String,
    /// Channels to signal server shutdown (one per bound IP)
    pub(super) shutdown_txs: Vec<oneshot::Sender<()>>,
    /// Handles to spawned server tasks for awaiting completion
    pub(super) task_handles: Vec<tokio::task::JoinHandle<()>>,
    /// The port the server is listening on
    pub port: u16,
    /// Results of binding attempts (for UI display)
    pub binding_results: Vec<BindingResult>,
    /// UDP discovery responder advertised while the server is running.
    pub(super) discovery_handle: Option<DiscoveryResponderHandle>,
}

/// Generous upper bound while waiting for in-flight HTTP work during disable/restart.
const GRACEFUL_SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(60);

impl ServerHandle {
    /// Stop the server gracefully
    pub async fn stop(&mut self) {
        self.stream_shutdown.cancel();
        if let Some(handle) = self.discovery_handle.take() {
            handle.stop().await;
        }
        for tx in self.shutdown_txs.drain(..) {
            let _ = tx.send(());
        }
        log::info!(
            "[Remote Server] Shutdown signal sent for port {}",
            self.port
        );

        let mut still_draining = false;
        for handle in self.task_handles.drain(..) {
            match tokio::time::timeout(GRACEFUL_SHUTDOWN_DRAIN_TIMEOUT, handle).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => log::warn!("[Remote Server] Server task panicked: {}", e),
                Err(_) => {
                    still_draining = true;
                    log::warn!(
                        "[Remote Server] Graceful shutdown still draining after {}s on port {}; proceeding",
                        GRACEFUL_SHUTDOWN_DRAIN_TIMEOUT.as_secs(),
                        self.port
                    );
                }
            }
        }
        if still_draining {
            log::info!(
                "[Remote Server] Shutdown proceeded while work may still be in flight on port {}",
                self.port
            );
        }
        log::info!(
            "[Remote Server] All server tasks stopped for port {}",
            self.port
        );
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stream_shutdown.cancel();
        if let Some(handle) = self.discovery_handle.take() {
            drop(handle);
        }

        for tx in self.shutdown_txs.drain(..) {
            let _ = tx.send(());
        }
        for handle in self.task_handles.drain(..) {
            handle.abort();
        }
    }
}
