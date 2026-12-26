//! Concurrent Transcription Tests (Issue #3)
//!
//! These tests verify correct behavior when multiple transcription requests
//! arrive simultaneously, simulating the scenario where:
//! - Host is doing local transcription
//! - Remote client sends transcription request at the same time
//!
//! The expected behavior is:
//! - Requests are serialized at the async mutex level
//! - Both requests complete successfully
//! - No deadlocks or race conditions occur

#[cfg(test)]
mod tests {
    use crate::remote::http::{create_routes, ClientActivityMap, ServerContext};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Semaphore;
    use tokio::time::sleep;

    fn test_transcription_guard() -> Arc<Semaphore> {
        Arc::new(Semaphore::new(1))
    }

    fn test_client_activity() -> ClientActivityMap {
        use std::collections::HashMap;
        use std::sync::Mutex;
        Arc::new(Mutex::new(HashMap::new()))
    }

    /// Mock context with configurable delay for simulating transcription time
    struct DelayedMockContext {
        delay_ms: u64,
        server_name: String,
        model_name: String,
    }

    impl DelayedMockContext {
        fn new(delay_ms: u64) -> Self {
            Self {
                delay_ms,
                server_name: "test-server".to_string(),
                model_name: "test-model".to_string(),
            }
        }
    }

    impl ServerContext for DelayedMockContext {
        fn license_cache(
            &self,
        ) -> std::sync::Arc<tokio::sync::RwLock<crate::commands::license::RuntimeLicenseCache>>
        {
            crate::remote::http::licensed_host_cache()
        }

        fn get_model_name(&self) -> String {
            self.model_name.clone()
        }

        fn get_server_name(&self) -> String {
            self.server_name.clone()
        }

        fn get_password(&self) -> Option<String> {
            None
        }

        fn transcribe(
            &self,
            audio_data: &[u8],
            _spoken_language: Option<&str>,
            _transcription_task: Option<&str>,
        ) -> Result<crate::transcription::TranscriptionResult, String> {
            // Simulate transcription time with blocking sleep
            // (real transcription is CPU-bound and blocking)
            std::thread::sleep(Duration::from_millis(self.delay_ms));

            let job = crate::transcription::TranscriptionJob::from_legacy_settings(
                crate::transcription::TranscriptionSource::RemoteServer,
                "remote",
                self.model_name.clone(),
                None,
                false,
            );
            Ok(crate::transcription::TranscriptionResult::new(
                &job,
                format!("Transcribed {} bytes", audio_data.len()),
            )
            .with_processing_duration_ms(Some(self.delay_ms)))
        }
    }

    /// Helper to start a test server and return its address
    async fn start_test_server<T: ServerContext + 'static>(
        ctx: Arc<T>,
    ) -> (
        std::net::SocketAddr,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
        let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();

        let handle = tokio::spawn(async move {
            let addr = ([127, 0, 0, 1], 0u16);
            let routes = create_routes(ctx, test_transcription_guard(), test_client_activity());

            let (addr, server) = warp::serve(routes).bind_with_graceful_shutdown(addr, async {
                shutdown_rx.await.ok();
            });

            let _ = addr_tx.send(addr);
            server.await;
        });

        let addr = addr_rx.await.expect("Server failed to start");
        (addr, shutdown_tx, handle)
    }

    /// Test: Requests complete in order (FIFO) due to fair mutex
    ///
    /// Verifies that Tokio's mutex provides fair ordering
    #[tokio::test]
    async fn test_request_completion_order_is_fifo() {
        let ctx = Arc::new(DelayedMockContext::new(30));
        let (addr, shutdown_tx, handle) = start_test_server(ctx.clone()).await;

        let client = reqwest::Client::new();
        let url = format!("http://{}/api/v1/transcribe", addr);

        // Track completion order
        let completion_order = Arc::new(tokio::sync::Mutex::new(Vec::new()));

        // Send 3 requests with slight delays between them
        let mut handles = Vec::new();
        for i in 0..3 {
            let client = client.clone();
            let url = url.clone();
            let order = completion_order.clone();

            // Stagger request starts slightly to establish arrival order
            sleep(Duration::from_millis(5)).await;

            handles.push(tokio::spawn(async move {
                let audio = vec![0u8; 100];
                let result = client
                    .post(&url)
                    .header("Content-Type", "audio/wav")
                    .body(audio)
                    .timeout(Duration::from_secs(10))
                    .send()
                    .await;

                if result.is_ok() {
                    order.lock().await.push(i);
                }
                (i, result)
            }));
        }

        // Wait for all to complete
        for handle in handles {
            let _ = handle.await;
        }

        // Check completion order is FIFO
        let order = completion_order.lock().await;
        assert_eq!(order.len(), 3, "All 3 requests should complete");
        assert_eq!(order[0], 0, "First request should complete first");
        assert_eq!(order[1], 1, "Second request should complete second");
        assert_eq!(order[2], 2, "Third request should complete third");

        // Cleanup
        let _ = shutdown_tx.send(());
        let _ = tokio::time::timeout(Duration::from_secs(5), handle).await;
    }
}
