use super::*;

#[test]
fn sidecar_error_codes_register_permanent_refusal_codes() {
    for code in ["no_suitable_gpu", "gpu_unsuitable", "cpu_isa_unsupported"] {
        assert!(
            SIDECAR_ERROR_CODES.contains(&code),
            "{code} must be registered in SIDECAR_ERROR_CODES"
        );
        assert!(is_permanent_gpu_refusal_code(code));
        let formatted = sidecar_error(code, "raw detail");
        assert!(
            formatted.contains(code) && !formatted.contains("unknown_code"),
            "expected known code {code}, got: {formatted}"
        );
        let diagnostic = classify_gpu_error(&formatted);
        assert_eq!(diagnostic.code, code);
        let expected_action = if code == "cpu_isa_unsupported" {
            "switch_engine"
        } else {
            "gpu_refused"
        };
        assert_eq!(diagnostic.action, expected_action);
        assert!(
            !diagnostic
                .message
                .to_ascii_lowercase()
                .contains("update your"),
            "refusal copy must not tell user to update graphics driver: {}",
            diagnostic.message
        );
    }
}

#[tokio::test]
async fn permanent_refusal_latch_blocks_retries_even_in_gpu_mode_and_preserves_cpu_routing() {
    let client = GpuSidecarClient::new();
    assert!(!client.is_permanently_refused());

    // Transient runtime failure does NOT permanently latch GPU mode.
    client
        .record_gpu_error(
            "gpu",
            "Vulkan sidecar probe_failed: Vulkan backend init failed",
        )
        .await;
    assert!(!client.is_permanently_refused());
    assert!(should_attempt_vulkan_warm_on_preload_with_refusal(
        "gpu",
        Some(false),
        client.is_permanently_refused(),
    ));

    // Permanent refusal latches the session even in explicit `gpu` mode.
    let err = sidecar_error("gpu_unsuitable", "warm encode took 6500ms");
    client.record_gpu_error("gpu", &err).await;
    assert!(client.is_permanently_refused());
    assert!(!should_attempt_vulkan_warm_on_preload_with_refusal(
        "gpu",
        Some(false),
        client.is_permanently_refused(),
    ));
    assert!(!should_attempt_vulkan_warm_on_preload_with_refusal(
        "auto",
        None,
        client.is_permanently_refused(),
    ));

    let status = client.status().await;
    assert_eq!(status.gpu_available, Some(false));
    assert_eq!(status.diagnostic_code, "gpu_unsuitable");
    assert_eq!(status.recommended_action, "gpu_refused");

    // Subsequent CPU status updates must preserve `gpu_available = Some(false)`
    // so router recommendations keep preferring CPU-friendly models.
    client.set_cpu_status("gpu", "CPU fallback").await;
    let status_after = client.status().await;
    assert_eq!(status_after.gpu_available, Some(false));
    assert_eq!(status_after.diagnostic_code, "gpu_unsuitable");
}

#[test]
fn probe_response_deserializes_with_and_without_probe_encode_ms() {
    let with_encode = serde_json::from_str::<SidecarResponse>(
        r#"{"type":"probe","id":9,"ok":true,"backend":"vulkan","load_time_ms":210,"probe_encode_ms":690}"#,
    )
    .expect("probe response with probe_encode_ms should parse");
    assert!(matches!(
        with_encode,
        SidecarResponse::Probe {
            id: 9,
            load_time_ms: 210,
            probe_encode_ms: Some(690),
            ..
        }
    ));

    let legacy = serde_json::from_str::<SidecarResponse>(
        r#"{"type":"probe","id":10,"ok":true,"backend":"vulkan","load_time_ms":150}"#,
    )
    .expect("legacy probe response without probe_encode_ms should still parse");
    assert!(matches!(
        legacy,
        SidecarResponse::Probe {
            id: 10,
            load_time_ms: 150,
            probe_encode_ms: None,
            ..
        }
    ));
}

#[test]
fn cpu_isa_guard_blocks_in_process_whisper_load_and_sidecar_spawn_when_unsupported() {
    crate::whisper::with_unsupported_cpu_for_test(|| {
        assert!(!crate::whisper::cpu_supported());

        let load_err = crate::whisper::transcriber::Transcriber::new(
            std::path::Path::new("/nonexistent/ggml-model.bin"),
            false,
        )
        .err()
        .expect("in-process Whisper load must fail cleanly when CPU ISA is unsupported");
        assert_eq!(load_err, crate::whisper::CPU_ISA_UNSUPPORTED_ERROR);

        let spawn_err = ensure_sidecar_spawn_prerequisites().expect_err(
            "Vulkan sidecar spawn prerequisites must fail cleanly when CPU ISA is unsupported",
        );
        assert_eq!(spawn_err, crate::whisper::CPU_ISA_UNSUPPORTED_ERROR);

        let diagnostic = classify_gpu_error(&spawn_err);
        assert_eq!(diagnostic.code, "cpu_isa_unsupported");
        assert!(is_permanent_gpu_refusal_code(diagnostic.code));
    });
}
