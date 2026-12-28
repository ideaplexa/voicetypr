use super::*;

#[tokio::test]
async fn preview_separates_committed_and_tentative_across_window_boundary() {
    struct MultiWindowHost {
        pin: String,
        guard: Arc<Semaphore>,
        cache: Arc<RwLock<crate::commands::license::RuntimeLicenseCache>>,
        shutdown: tokio_util::sync::CancellationToken,
        calls: AtomicUsize,
    }
    impl ServerContext for MultiWindowHost {
        fn tls_fingerprint(&self) -> Option<String> {
            Some(self.pin.clone())
        }
        fn get_password(&self) -> Option<String> {
            Some("fixture".into())
        }
        fn stream_shutdown(&self) -> tokio_util::sync::CancellationToken {
            self.shutdown.clone()
        }
        fn get_model_name(&self) -> String {
            "tiny".into()
        }
        fn get_server_name(&self) -> String {
            "fixture".into()
        }
        fn license_cache(&self) -> Arc<RwLock<crate::commands::license::RuntimeLicenseCache>> {
            self.cache.clone()
        }
        fn preview_window(
            &self,
            _wav: &[u8],
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<TranscriptionResult, String> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(result(if n == 0 { "hello" } else { "world" }))
        }
        fn transcribe(
            &self,
            _wav: &[u8],
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<TranscriptionResult, String> {
            Ok(result("hello world"))
        }
    }

    let (acceptor, pin) = crate::tls::sharing::load("fixture3", None, |_| Ok(())).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer = Peer::new(
        "127.0.0.1".into(),
        listener.local_addr().unwrap().port(),
        Some("fixture".into()),
    )
    .with_trust(Some(pin.clone()), false);
    let host = Arc::new(MultiWindowHost {
        pin,
        guard: Arc::new(Semaphore::new(1)),
        cache: http::licensed_host_cache(),
        shutdown: Default::default(),
        calls: AtomicUsize::new(0),
    });
    let routes = http::create_routes_with_limits(
        host.clone(),
        host.guard.clone(),
        Default::default(),
        Duration::from_secs(5),
        512 * 1024,
        UploadLimits::default(),
    );
    let task = tokio::spawn(warp::serve(routes).serve_incoming_with_graceful_shutdown(
        tls_incoming(listener, acceptor),
        std::future::pending(),
    ));

    let mut ws = connect(&peer).await.unwrap();
    let start_8k = Control::Start {
        session_id: 9,
        sample_rate: 8000,
        channels: 1,
        language: None,
        context: None,
    };
    ws.send(Message::text(serde_json::to_string(&start_8k).unwrap()))
        .await
        .unwrap();
    assert!(matches!(event(&mut ws).await, Event::Started { .. }));
    // Send 6.5s at 8kHz mono (104,000 bytes) in <=64KiB chunks: window 1 is complete (96,000B),
    // leaving 8,000B for window 2 tentative.
    ws.send(Message::binary(vec![0; 60000])).await.unwrap();
    ws.send(Message::binary(vec![0; 44000])).await.unwrap();

    let first = event(&mut ws).await;
    assert!(
        matches!(first, Event::Partial { ref committed, ref tentative, .. } if committed == "hello" && tentative.is_empty()),
        "expected committed first window, got {first:?}"
    );
    let second = event(&mut ws).await;
    assert!(
        matches!(second, Event::Partial { ref committed, ref tentative, .. } if committed == "hello" && tentative == " world"),
        "expected space-separated tentative across window boundary, got {second:?}"
    );
    task.abort();
    host.shutdown.cancel();
}
