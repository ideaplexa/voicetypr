use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tauri::AppHandle;
use tokio::sync::{oneshot, Semaphore};

use super::super::discovery::{start_discovery_responder, DiscoveryResponderConfig};
use super::super::http::{create_routes, ClientActivityMap};
use super::super::transcription::{
    RealTranscriptionContext, SharedServerState, TranscriptionServerConfig,
};
use super::handle::{BindingResult, ServerHandle};
use super::tls_stream::{tls_incoming, PermittedTlsStream};
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
use super::whisper_cache::set_remote_whisper_cache_handle;

/// Server lifecycle manager
pub struct RemoteServerManager {
    #[cfg(test)]
    pub(super) fail_identity_write: bool,
    /// Handle to the currently running server (if any)
    pub(super) handle: Option<ServerHandle>,
    /// Server configuration
    pub(super) config: Option<TranscriptionServerConfig>,
    /// Shared state for dynamic model updates (only valid while server is running)
    pub(super) shared_state: Option<SharedServerState>,
    /// Tracks distinct client IPs for recent-connection counting (cleared on server stop)
    pub(super) client_activity: Option<ClientActivityMap>,
}

impl Default for RemoteServerManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteServerManager {
    /// Create a new server manager
    pub fn new() -> Self {
        Self {
            #[cfg(test)]
            fail_identity_write: false,
            handle: None,
            config: None,
            shared_state: None,
            client_activity: None,
        }
    }

    /// Check if the server is currently running
    pub fn is_running(&self) -> bool {
        self.handle.is_some()
    }

    /// Get the port the server is listening on (if running)
    #[cfg(test)]
    pub fn get_port(&self) -> Option<u16> {
        self.handle.as_ref().map(|h| h.port)
    }

    /// Start the remote transcription server
    ///
    /// # Arguments
    /// * `port` - Port to listen on
    /// * `password` - Optional password for authentication
    /// * `server_name` - Display name for this server
    /// * `model_path` - Path to the currently selected model
    /// * `model_name` - Name of the current model
    /// * `engine` - Transcription engine (whisper, parakeet, etc.)
    /// * `app_handle` - Optional AppHandle for Parakeet support
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        &mut self,
        port: u16,
        password: Option<String>,
        server_name: String,
        model_path: PathBuf,
        model_name: String,
        engine: String,
        app_handle: Option<AppHandle>,
    ) -> Result<(), String> {
        if crate::enterprise_policy::current().blocks_network_sharing() {
            return Err(crate::enterprise_policy::NETWORK_SHARING_BLOCKED.to_string());
        }
        let start_time = Instant::now();
        log::info!("⏱️ [SERVER TIMING] start() called");

        // Stop existing server if running
        if self.handle.is_some() {
            log::info!(
                "⏱️ [SERVER TIMING] Stopping existing server... (+{}ms)",
                start_time.elapsed().as_millis()
            );
            self.stop().await;
            log::info!(
                "⏱️ [SERVER TIMING] Existing server stopped (+{}ms)",
                start_time.elapsed().as_millis()
            );
        }

        #[cfg(test)]
        let identity = if self.fail_identity_write {
            crate::tls::sharing::load("fixture1", None, |_| Err("storage unavailable".into()))
        } else {
            crate::tls::sharing::identity(app_handle.as_ref())
        };
        #[cfg(not(test))]
        let identity = crate::tls::sharing::identity(app_handle.as_ref());
        let (acceptor, fingerprint) = identity?;
        let config = TranscriptionServerConfig {
            server_name: server_name.clone(),
            password: password.clone(),
            model_path: model_path.clone(),
            model_name: model_name.clone(),
        };

        self.config = Some(config.clone());

        // Create shared state for dynamic model updates
        let shared_state = SharedServerState::new(model_name, model_path, engine.clone());
        self.shared_state = Some(shared_state.clone());

        // Create the transcription context with shared state and app handle
        // App handle is needed for Parakeet engine support
        let mut context = RealTranscriptionContext::new_with_shared_state(
            server_name.clone(),
            password,
            shared_state.clone(),
            app_handle.clone(),
        );
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        let whisper_cache = context.whisper_cache_handle();
        context.tls_fingerprint = Some(fingerprint.clone());
        let stream_shutdown = context.stream_shutdown.clone();
        let ctx = Arc::new(context);
        log::info!(
            "⏱️ [SERVER TIMING] Context created (+{}ms)",
            start_time.elapsed().as_millis()
        );

        // Get all local IPs to bind to
        // On Intel Macs, binding to 0.0.0.0 doesn't work properly for non-localhost connections,
        // so we bind to each specific IP address instead
        let mut bind_ips: Vec<IpAddr> = Vec::new();

        // Always include localhost
        bind_ips.push(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));

        // Add all network interface IPs (only IPv4 for now - IPv6 link-local addresses cause binding issues)
        log::info!(
            "⏱️ [SERVER TIMING] Listing network interfaces... (+{}ms)",
            start_time.elapsed().as_millis()
        );
        if let Ok(interfaces) = local_ip_address::list_afinet_netifas() {
            for (name, ip) in interfaces {
                // Skip loopback and IPv6 addresses (IPv6 link-local addresses like fe80:: can't be bound without scope ID)
                if !ip.is_loopback() && ip.is_ipv4() {
                    log::info!("[Remote Server] Found interface {}: {}", name, ip);
                    bind_ips.push(ip);
                }
            }
        }
        log::info!(
            "⏱️ [SERVER TIMING] Found {} IPs to bind (+{}ms)",
            bind_ips.len(),
            start_time.elapsed().as_millis()
        );

        log::info!(
            "[Remote Server] Starting server on {} IPs as '{}': {:?}",
            bind_ips.len(),
            server_name,
            bind_ips
        );

        let mut shutdown_txs = Vec::new();
        let mut task_handles = Vec::new();
        let mut bound_ips = Vec::new();
        let mut binding_results = Vec::new();
        let transcription_guard = Arc::new(Semaphore::new(1));
        let client_activity: ClientActivityMap = Arc::new(Mutex::new(HashMap::new()));
        self.client_activity = Some(client_activity.clone());

        let routes = create_routes(ctx, transcription_guard, client_activity);
        for ip in bind_ips {
            let bind_start = Instant::now();
            let addr: SocketAddr = SocketAddr::new(ip, port);
            let ip_str = ip.to_string();

            // Create shutdown channel for this instance
            let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

            let shutdown_ip = ip_str.clone();
            let server_ip = ip_str.clone();

            // Try to bind to this address using try_bind
            log::info!(
                "⏱️ [SERVER TIMING] Binding to {}... (+{}ms)",
                addr,
                start_time.elapsed().as_millis()
            );
            match tokio::net::TcpListener::bind(addr).await {
                Ok(listener) => {
                    let bound_addr = addr;
                    let incoming = tls_incoming(listener, acceptor.clone());
                    // Warp's serve_incoming adapter discards the peer address.
                    // Preserve it for authenticated active-device accounting.
                    use warp::hyper::{
                        server::accept::from_stream,
                        service::{make_service_fn, service_fn, Service},
                        Request, Server,
                    };
                    let service = warp::service(routes.clone());
                    let factory = make_service_fn(move |tls: &PermittedTlsStream| {
                        let peer = tls.peer_addr();
                        let service = service.clone();
                        async move {
                            Ok::<_, std::convert::Infallible>(service_fn(
                                move |mut req: Request<_>| {
                                    if let Some(addr) = peer {
                                        req.extensions_mut().insert(addr);
                                    }
                                    service.clone().call(req)
                                },
                            ))
                        }
                    });
                    let server_future = Server::builder(from_stream(incoming))
                        .http1_only(true)
                        .http1_keepalive(false)
                        .serve(factory)
                        .with_graceful_shutdown(async move {
                            shutdown_rx.await.ok();
                            log::info!("[Remote Server] Draining {}", shutdown_ip);
                        });
                    shutdown_txs.push(shutdown_tx);

                    let handle = tokio::spawn(async move {
                        if server_future.await.is_err() {
                            log::warn!("[Remote Server] TLS listener stopped unexpectedly");
                        }
                        log::info!("[Remote Server] Server task completed for {}", server_ip);
                    });
                    task_handles.push(handle);

                    bound_ips.push(ip);
                    binding_results.push(BindingResult {
                        ip: ip_str.clone(),
                        success: true,
                        error: None,
                    });
                    log::info!(
                        "⏱️ [SERVER TIMING] Bound to {} in {}ms (+{}ms total)",
                        bound_addr,
                        bind_start.elapsed().as_millis(),
                        start_time.elapsed().as_millis()
                    );
                }
                Err(e) => {
                    // Log the error but continue with other IPs
                    let error_msg = format!("{}", e);
                    log::warn!(
                        "⏱️ [SERVER TIMING] Failed to bind to {} in {}ms: {}",
                        addr,
                        bind_start.elapsed().as_millis(),
                        error_msg
                    );
                    binding_results.push(BindingResult {
                        ip: ip_str,
                        success: false,
                        error: Some(error_msg),
                    });
                }
            }
        }

        // Check if we successfully bound to at least one address
        if bound_ips.is_empty() {
            return Err("Failed to bind to any IP address".to_string());
        }

        let discovery_handle = match app_handle.as_ref() {
            Some(_) => {
                let machine_id = crate::remote::discovery::sharing_machine_id()
                    .unwrap_or_else(|_| "unknown".to_string());
                match start_discovery_responder(DiscoveryResponderConfig {
                    server_name: server_name.clone(),
                    model_name: {
                        let state = shared_state.clone();
                        Arc::new(move || state.get_model_name())
                    },
                    port,
                    auth_required: self
                        .config
                        .as_ref()
                        .is_some_and(|config| config.password.is_some()),
                    machine_id,
                    tls_fingerprint: Some(fingerprint.clone()),
                })
                .await
                {
                    Ok(handle) => Some(handle),
                    Err(error) => {
                        log::warn!("[Remote Discovery] disabled: {}", error);
                        None
                    }
                }
            }
            None => None,
        };

        self.handle = Some(ServerHandle {
            stream_shutdown,
            tls_fingerprint: fingerprint,
            shutdown_txs,
            task_handles,
            port,
            binding_results,
            discovery_handle,
        });
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            set_remote_whisper_cache_handle(Some(whisper_cache));
        }

        log::info!(
            "⏱️ [SERVER TIMING] Server STARTED - total: {}ms (port={}, model='{}')",
            start_time.elapsed().as_millis(),
            port,
            self.config
                .as_ref()
                .map(|c| c.model_name.as_str())
                .unwrap_or("unknown")
        );

        Ok(())
    }

    /// Capture the live model (including remote-control changes) for rollback.
    pub(crate) fn running_config(&self) -> Option<(u16, TranscriptionServerConfig, String)> {
        let port = self.handle.as_ref()?.port;
        let mut config = self.config.clone()?;
        let model = self.shared_state.as_ref()?.snapshot();
        config.model_name = model.model_name;
        config.model_path = model.model_path;
        Some((port, config, model.engine))
    }

    /// Stop the remote transcription server
    pub async fn stop(&mut self) {
        if let Some(mut handle) = self.handle.take() {
            let port = handle.port;
            handle.stop().await;
            log::info!("[Remote Server] Server STOPPED (was on port {})", port);
        }
        self.config = None;
        self.shared_state = None;
        self.client_activity = None;
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            set_remote_whisper_cache_handle(None);
        }
    }

    /// Update the model being served (without restarting server)
    ///
    /// This updates the shared state that the running server reads from,
    /// so the change takes effect immediately for new requests.
    pub fn update_model(&mut self, model_path: PathBuf, model_name: String, engine: String) {
        // Update config for tracking
        if let Some(config) = &mut self.config {
            config.model_path = model_path.clone();
            config.model_name = model_name.clone();
        }

        // Update shared state - this is what the running server actually reads
        if let Some(shared_state) = &self.shared_state {
            shared_state.update_model(model_name.clone(), model_path, engine.clone());
            log::info!(
                "[Remote Server] Model dynamically updated to '{}' (engine: {})",
                model_name,
                engine
            );
        }
    }

    /// Get the current server configuration
    #[cfg(test)]
    pub fn get_config(&self) -> Option<&TranscriptionServerConfig> {
        self.config.as_ref()
    }
}
