/// A live stand-in process that waits on its stdin, for the bookkeeping only.
fn idle_process() -> super::GpuSidecarProcess {
    let mut command = if cfg!(windows) {
        let mut command = tokio::process::Command::new("cmd");
        command.args(["/C", "pause"]);
        command
    } else {
        tokio::process::Command::new("cat")
    };
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    super::GpuSidecarProcess {
        child,
        stdin,
        stdout: tokio::io::AsyncBufReadExt::lines(tokio::io::BufReader::new(stdout)),
        model: None,
    }
}

#[tokio::test]
async fn the_sidecar_holds_a_model_only_after_a_successful_reply_while_alive_and_idle() {
    use super::{SidecarRequest, SidecarResponse};
    let model = std::path::Path::new("models/large-v3-turbo.bin");
    let transcribe = SidecarRequest::Transcribe {
        id: 1,
        model_path: "models/large-v3-turbo.bin",
        audio_path: "take.wav",
        language: None,
        translate: false,
        initial_prompt: None,
    };
    let reply = |ok| SidecarResponse::Transcription {
        id: 1,
        ok,
        backend: "vulkan".into(),
        text: String::new(),
        transcript_language: None,
        segments: Vec::new(),
        audio_duration_ms: 0,
        processing_duration_ms: 0,
    };
    let client = super::GpuSidecarClient::new();
    *client.process.lock().await = Some(idle_process());
    assert!(!client.holds_model(model), "nothing decoded yet");

    let mut process = client.process.lock().await;
    let sidecar = process.as_mut().unwrap();
    sidecar.note_reply(&transcribe, &reply(true));
    assert!(!client.holds_model(model), "busy with a request");
    drop(process);
    assert!(client.holds_model(model));
    assert!(!client.holds_model(std::path::Path::new("models/base.en.bin")));

    let mut process = client.process.lock().await;
    let sidecar = process.as_mut().unwrap();
    sidecar.note_reply(&transcribe, &reply(false));
    drop(process);
    assert!(
        !client.holds_model(model),
        "a failed reply leaves it unknown"
    );

    let mut process = client.process.lock().await;
    let sidecar = process.as_mut().unwrap();
    sidecar.note_reply(&transcribe, &reply(true));
    sidecar.child.start_kill().unwrap();
    sidecar.child.wait().await.unwrap();
    drop(process);
    assert!(!client.holds_model(model), "the sidecar has exited");
}

#[test]
fn sidecar_replies_never_carry_a_path_or_transcript_into_an_error() {
    let parse = super::parse_response(r#"{"type":"private/model.bin"}"#).unwrap_err();
    assert!(parse.starts_with("failed to parse Vulkan sidecar response"));
    assert!(!parse.contains("private"));

    let error = super::sidecar_error(
        "context_failed",
        r"failed to load C:\Users\me\model.bin or ./models/x.bin: no vulkan device",
    );
    assert_eq!(error, "Vulkan sidecar context_failed: no Vulkan device");

    let reply = super::SidecarResponse::Transcription {
        id: 1,
        ok: true,
        backend: "vulkan".into(),
        text: "secret words".into(),
        transcript_language: None,
        segments: Vec::new(),
        audio_duration_ms: 0,
        processing_duration_ms: 0,
    };
    assert_eq!(reply.kind(), "transcription");
}

#[test]
fn quoted_paths_with_spaces_leave_no_component_in_a_sidecar_error() {
    let windows =
        r#"failed to load "C:\Users\Jane Doe\My Models\ggml base.en.bin": no vulkan device"#;
    let posix = "cannot open '/Users/jane doe/Library/Application Support/voice notes/take 12.wav'";
    let uri = "file:///home/sam%20lee/Private%20Clips/clip%201.wav not found";
    for (code, message) in [
        ("context_failed", windows),
        ("transcription_failed", posix),
        ("probe_failed", uri),
        ("C:\\Users\\Jane Doe\\code", posix),
    ] {
        let error = super::sidecar_error(code, message).to_ascii_lowercase();
        for piece in [
            "users",
            "jane",
            "doe",
            "my models",
            "ggml",
            "base.en",
            "library",
            "application",
            "support",
            "voice notes",
            "take 12",
            ".wav",
            "home",
            "sam",
            "private",
            "clip",
        ] {
            assert!(!error.contains(piece), "{piece} leaked");
        }
    }
}

#[test]
fn a_sidecar_error_keeps_the_diagnostic_its_text_maps_to() {
    let path = r"C:\Users\Jane Doe\model.bin";
    for (code, message) in [
        ("context_failed", format!("{path}: no vulkan device")),
        (
            "context_failed",
            format!("vulkan loader missing near {path}"),
        ),
        ("probe_failed", "vkCreateInstance failed".to_string()),
        (
            "transcription_failed",
            format!("decode of {path} timed out"),
        ),
        ("transcription_failed", format!("could not read {path}")),
        (
            "invalid_request",
            "model path contains invalid bytes".to_string(),
        ),
        ("invalid_request", "failed to parse request".to_string()),
        ("stdin_read_failed", "broken pipe".to_string()),
        (
            "no_suitable_gpu",
            "no suitable Vulkan GPU device found".to_string(),
        ),
        (
            "gpu_unsuitable",
            "Vulkan warm encode took 6500ms; GPU is too slow or unsuitable".to_string(),
        ),
        (
            "cpu_isa_unsupported",
            "CPU lacks required AVX2/FMA/F16C instruction support".to_string(),
        ),
        ("something_new", "vulkan backend init failed".to_string()),
    ] {
        let raw = classify_gpu_error(&format!("{code}: {message}")).code;
        let kept = classify_gpu_error(&super::sidecar_error(code, &message)).code;
        assert_eq!(kept, raw, "{code}");
    }
}

use super::{
    classify_gpu_error, seconds_to_duration_ms, should_attempt_vulkan_warm_on_preload,
    sidecar_search_dirs, sidecar_segments_to_transcription_segments,
    transcription_timeout_for_duration, GpuSidecarClient, SidecarRequest, SidecarResponse,
    SidecarSegment, DEFAULT_TRANSCRIPTION_TIMEOUT, MAX_TRANSCRIPTION_TIMEOUT_SECS,
    MIN_TRANSCRIPTION_TIMEOUT_SECS, PROBE_REQUEST_TIMEOUT,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use super::{drain_reply, send_cancel, InFlight, ProcessLease, StopInPlace, CANCEL_GRACE};
use tokio::io::Lines;

/// A fake sidecar on the far end of a pipe: it answers a cancel for the
/// running request after `stop_after`, or never when `None`.
fn fake_sidecar(
    stop_after: Option<Duration>,
) -> (
    tokio::io::DuplexStream,
    Lines<tokio::io::BufReader<tokio::io::DuplexStream>>,
    tokio::task::JoinHandle<Option<String>>,
) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let (host_in, sidecar_in) = tokio::io::duplex(4096);
    let (mut sidecar_out, host_out) = tokio::io::duplex(4096);
    let task = tokio::spawn(async move {
        let mut lines = tokio::io::BufReader::new(sidecar_in).lines();
        let cancel = lines.next_line().await.ok().flatten()?;
        let Some(stop_after) = stop_after else {
            // A hung sidecar keeps its pipes open and never answers.
            std::future::pending::<()>().await;
            return None;
        };
        tokio::time::sleep(stop_after).await;
        // An unrelated line first: the host skips it.
        sidecar_out
            .write_all(b"{\"type\":\"health\",\"id\":3,\"ok\":true,\"backend\":\"vulkan\"}\n")
            .await
            .ok()?;
        sidecar_out
            .write_all(b"{\"type\":\"error\",\"id\":9,\"ok\":false,\"code\":\"cancelled\",\"message\":\"transcription cancelled\"}\n")
            .await
            .ok()?;
        Some(cancel)
    });
    (host_in, tokio::io::BufReader::new(host_out).lines(), task)
}

/// Stated bound: an aborted transcription either stops inside the sidecar and
/// keeps the process, or is given up on within CANCEL_GRACE (1 s) and killed.
#[tokio::test]
async fn a_cancelled_transcription_stops_in_place_within_the_grace() {
    let (mut stdin, mut stdout, sidecar) = fake_sidecar(Some(Duration::from_millis(30)));
    let started = std::time::Instant::now();
    assert!(send_cancel(&mut stdin, 9).await);
    assert!(drain_reply(&mut stdout, 9, CANCEL_GRACE).await);
    assert!(started.elapsed() < Duration::from_millis(500));
    let cancel: serde_json::Value = serde_json::from_str(&sidecar.await.unwrap().unwrap()).unwrap();
    assert_eq!(cancel, serde_json::json!({ "type": "cancel", "id": 9 }));
}

#[tokio::test]
async fn a_sidecar_that_does_not_stop_is_given_up_after_the_grace() {
    let (mut stdin, mut stdout, _sidecar) = fake_sidecar(None);
    let grace = Duration::from_millis(200);
    let started = std::time::Instant::now();
    assert!(send_cancel(&mut stdin, 9).await);
    assert!(!drain_reply(&mut stdout, 9, grace).await);
    let waited = started.elapsed();
    assert!(
        waited >= grace && waited < grace + Duration::from_millis(300),
        "{waited:?}"
    );
}

#[tokio::test]
async fn abort_sets_flag_and_is_consumed() {
    let client = GpuSidecarClient::new();

    tokio::time::timeout(Duration::from_secs(1), client.abort_active_process())
        .await
        .expect("idle abort should not wait for the full timeout");

    assert!(!client.abort_pending());
}

#[test]
fn a_stale_abort_leaves_the_current_request_alone() {
    let client = GpuSidecarClient::new();
    let older_take = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let current_take = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _request = client.begin_request(Some(current_take.clone()));

    assert!(!client.abort_request(&older_take));
    assert!(!client.abort_pending());
    assert!(client.is_serving(&current_take));
}

#[tokio::test]
async fn the_owners_abort_stops_its_request() {
    let client = Arc::new(GpuSidecarClient::new());
    let current_take = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _request = client.begin_request(Some(current_take.clone()));
    let waiter_client = Arc::clone(&client);
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let waiter = tokio::spawn(async move {
        let notified = waiter_client.abort_notified_for_test();
        ready_tx.send(()).unwrap();
        notified.await;
    });
    ready_rx.await.unwrap();

    assert!(client.abort_request(&current_take));
    assert!(client.abort_pending());
    tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .expect("the in-flight request is woken to abort")
        .unwrap();
}

#[test]
fn a_request_whose_owner_was_already_cancelled_aborts_at_admission() {
    let client = GpuSidecarClient::new();
    let take = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let _request = client.admit(Some(take));
    assert!(client.abort_pending());

    let next = GpuSidecarClient::new();
    let _request = next.admit(Some(Arc::new(std::sync::atomic::AtomicBool::new(false))));
    assert!(!next.abort_pending());
}

/// A stand-in child: `stops` says whether it answers a cancel in time.
struct FakeChild {
    stops: bool,
    asked: Asked,
}

impl StopInPlace for FakeChild {
    async fn stop_in_place(&mut self, id: u64, cancel_sent: bool) -> bool {
        self.asked.lock().unwrap().push((id, cancel_sent));
        tokio::time::sleep(Duration::from_millis(20)).await;
        self.stops
    }
}

type Asked = Arc<std::sync::Mutex<Vec<(u64, bool)>>>;
type FakeProcess = Arc<tokio::sync::Mutex<Option<FakeChild>>>;

fn fake(stops: bool) -> (FakeProcess, Asked) {
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let child = FakeChild {
        stops,
        asked: asked.clone(),
    };
    (Arc::new(tokio::sync::Mutex::new(Some(child))), asked)
}

/// Abandon a request whose task is aborted while it is `in_flight`.
async fn abandon(process: &FakeProcess, in_flight: InFlight) {
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let process = process.clone();
    let abandoned = async move {
        let mut lease = ProcessLease::new(process.lock_owned().await);
        lease.in_flight = in_flight;
        entered_tx.send(()).unwrap();
        std::future::pending::<()>().await;
    };
    tokio::select! {
        _ = abandoned => unreachable!(),
        _ = entered_rx => {}
    }
}

#[tokio::test]
async fn an_abandoned_request_discards_the_process_it_was_waiting_on() {
    let (process, asked) = fake(true);
    abandon(&process, InFlight::Unstoppable).await;
    assert!(
        process.lock().await.is_none(),
        "take B never inherits A's child"
    );
    assert!(asked.lock().unwrap().is_empty());

    let (finished, _) = fake(true);
    drop(ProcessLease::new(finished.clone().lock_owned().await));
    assert!(
        finished.lock().await.is_some(),
        "a completed request keeps the warm process"
    );
}

/// The production cancel paths abort the task that owns the request. The
/// abandoned transcription is still stopped in place, the next request
/// waits for that stop, and the model stays loaded only when it stopped.
#[tokio::test]
async fn an_abandoned_transcription_is_stopped_in_place_before_the_next_request() {
    let (process, asked) = fake(true);
    abandon(&process, InFlight::Transcribing(7)).await;
    assert!(process.lock().await.is_some(), "the warm child is kept");
    assert_eq!(*asked.lock().unwrap(), vec![(7, false)]);

    let (process, asked) = fake(true);
    abandon(&process, InFlight::Cancelling(8)).await;
    assert!(process.lock().await.is_some());
    assert_eq!(
        *asked.lock().unwrap(),
        vec![(8, true)],
        "the cancel is not sent twice"
    );

    let (process, _) = fake(false);
    abandon(&process, InFlight::Transcribing(9)).await;
    assert!(
        process.lock().await.is_none(),
        "a child that does not stop never serves the next request"
    );
}

#[test]
fn an_abort_after_its_request_ended_is_a_no_op() {
    let client = GpuSidecarClient::new();
    let older_take = Arc::new(std::sync::atomic::AtomicBool::new(false));
    drop(client.begin_request(Some(older_take.clone())));

    assert!(!client.abort_request(&older_take));
    assert!(!client.abort_pending());
    assert!(!client.is_serving(&older_take));
}

#[tokio::test]
async fn notify_wakes_waiter() {
    let client = Arc::new(GpuSidecarClient::new());
    let waiter_client = Arc::clone(&client);
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let waiter = tokio::spawn(async move {
        let notified = waiter_client.abort_notified_for_test();
        ready_tx
            .send(())
            .expect("waiter readiness signal should send");
        notified.await;
    });

    ready_rx
        .await
        .expect("waiter readiness signal should be received");
    client.abort_active_process().await;

    tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .expect("abort notify should wake waiter")
        .expect("waiter task should complete");
}

#[test]
fn sidecar_search_dirs_do_not_traverse_parent_directories() {
    let dirs = sidecar_search_dirs(
        Some(PathBuf::from("/opt/Voicetypr/resources")),
        Some(PathBuf::from("/opt/Voicetypr/voicetypr.exe")),
        None,
    );

    assert!(dirs.contains(&PathBuf::from("/opt/Voicetypr/resources")));
    assert!(dirs.contains(&PathBuf::from(
        "/opt/Voicetypr/resources/sidecar/whisper-vulkan/dist"
    )));
    assert!(dirs.contains(&PathBuf::from("/opt/Voicetypr")));
    assert!(!dirs.contains(&PathBuf::from("/opt")));
    assert!(!dirs.contains(&PathBuf::from("/")));
}

#[test]
fn transcribe_requests_use_duration_based_timeout() {
    let probe = SidecarRequest::Probe {
        id: 1,
        model_path: "model.bin",
    };
    let transcribe = SidecarRequest::Transcribe {
        id: 2,
        model_path: "model.bin",
        audio_path: "missing-audio.wav",
        language: None,
        translate: false,
        initial_prompt: None,
    };

    assert_eq!(probe.response_timeout(), PROBE_REQUEST_TIMEOUT);
    assert_eq!(transcribe.response_timeout(), DEFAULT_TRANSCRIPTION_TIMEOUT);
    // No audio_ctx is sent: the sidecar's stock params retain full context.
    assert!(serde_json::to_value(&transcribe)
        .unwrap()
        .get("audio_ctx")
        .is_none());
}

// Exercise the sidecar's real cache and parameter logic without a Vulkan SDK.
#[path = "../../../../sidecar/whisper-vulkan/src/decode.rs"]
mod vulkan_decode;

#[test]
fn gap_recovery_ends_by_half_of_the_reply_timeout() {
    for seconds in [0, 1, 30, 59, 60, 61, 300, 434, 435, 436, 3_600] {
        let limit = vulkan_decode::recovery_time_limit(seconds * 16_000);
        let timeout = transcription_timeout_for_duration(seconds as f64);
        assert!(limit * 2 <= timeout, "{seconds}s: {limit:?} of {timeout:?}");
    }
}

#[test]
fn vulkan_decoder_leaves_audio_context_at_stock_default() {
    let source = include_str!("../../../../sidecar/whisper-vulkan/src/main.rs");
    let body = source
        .split("fn transcribe_with_context(")
        .nth(1)
        .unwrap()
        .split("fn load_audio_16khz_mono(")
        .next()
        .unwrap();
    assert!(!body.contains(".set_audio_ctx("));
}

#[test]
fn transcription_timeout_scales_with_audio_duration_and_stays_bounded() {
    assert_eq!(
        transcription_timeout_for_duration(1.0),
        std::time::Duration::from_secs(MIN_TRANSCRIPTION_TIMEOUT_SECS)
    );
    assert_eq!(
        transcription_timeout_for_duration(600.0),
        std::time::Duration::from_secs(MAX_TRANSCRIPTION_TIMEOUT_SECS)
    );
}

#[test]
fn should_attempt_vulkan_warm_on_preload_respects_mode_and_prior_failure() {
    assert!(!should_attempt_vulkan_warm_on_preload("cpu", None));
    assert!(!should_attempt_vulkan_warm_on_preload("cpu", Some(true)));
    assert!(should_attempt_vulkan_warm_on_preload("gpu", None));
    assert!(should_attempt_vulkan_warm_on_preload("gpu", Some(false)));
    assert!(should_attempt_vulkan_warm_on_preload("auto", None));
    assert!(should_attempt_vulkan_warm_on_preload("auto", Some(true)));
    assert!(!should_attempt_vulkan_warm_on_preload("auto", Some(false)));
}

#[test]
fn gpu_error_classifier_reports_missing_vulkan_loader() {
    let diagnostic = classify_gpu_error(
        "Vulkan loader missing: install or update your NVIDIA, AMD, or Intel graphics driver so vulkan-1.dll is available.",
    );

    assert_eq!(diagnostic.code, "vulkan_loader_missing");
    assert_eq!(diagnostic.action, "update_graphics_driver");
    assert!(diagnostic.message.contains("NVIDIA, AMD, or Intel"));
}

#[test]
fn gpu_error_classifier_separates_packaging_from_protocol_errors() {
    let missing_sidecar =
        classify_gpu_error("Whisper Vulkan sidecar not found. Searched: C:\\app\\missing.exe");
    assert_eq!(missing_sidecar.code, "sidecar_missing");
    assert_eq!(missing_sidecar.action, "report_bug");

    let protocol = classify_gpu_error(
        "failed to parse Vulkan sidecar response: expected value; response_bytes=4",
    );
    assert_eq!(protocol.code, "sidecar_protocol_error");
    assert_eq!(protocol.action, "report_bug");
}

#[test]
fn gpu_error_classifier_maps_runtime_failures_to_driver_guidance() {
    let no_device = classify_gpu_error("probe_failed: no Vulkan device available");
    assert_eq!(no_device.code, "vulkan_device_missing");
    assert_eq!(no_device.action, "update_graphics_driver");

    let init_failed = classify_gpu_error("context_failed: vkCreateInstance returned -9");
    assert_eq!(init_failed.code, "driver_or_runtime_failed");
    assert_eq!(init_failed.action, "update_graphics_driver");

    let timeout = classify_gpu_error("Vulkan sidecar request timed out");

    let unknown_io = classify_gpu_error("failed to read model header");
    assert_eq!(unknown_io.code, "gpu_failed");
    assert_eq!(unknown_io.action, "use_cpu");
    assert_eq!(timeout.code, "sidecar_timeout");
    assert_eq!(timeout.action, "use_cpu");
}

#[test]
fn sidecar_timing_responses_deserialize_from_json_numbers() {
    let probe = serde_json::from_str::<SidecarResponse>(
        r#"{"type":"probe","id":7,"ok":true,"backend":"vulkan","load_time_ms":123}"#,
    )
    .expect("probe response should parse");
    assert!(matches!(
        probe,
        SidecarResponse::Probe {
            id: 7,
            load_time_ms: 123,
            ..
        }
    ));

    let transcription = serde_json::from_str::<SidecarResponse>(
        r#"{"type":"transcription","id":8,"ok":true,"backend":"vulkan","text":"hello","transcript_language":"en","segments":[{"start":0.0,"end":1.5,"text":"hello"}],"audio_duration_ms":1500,"processing_duration_ms":456}"#,
    )
    .expect("transcription response should parse");
    assert!(matches!(
        transcription,
        SidecarResponse::Transcription {
            id: 8,
            processing_duration_ms: 456,
            audio_duration_ms: 1500,
            ..
        }
    ));
}

#[test]
fn sidecar_segments_map_to_transcription_segments_without_speaker_id() {
    let segments = sidecar_segments_to_transcription_segments(vec![SidecarSegment {
        start: 0.5,
        end: 2.25,
        text: "hello".to_string(),
    }]);

    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].text, "hello");
    assert_eq!(segments[0].start_ms, Some(500));
    assert_eq!(segments[0].end_ms, Some(2250));
    assert_eq!(segments[0].speaker_id, None);
}

#[test]
fn seconds_to_duration_ms_rejects_invalid_values() {
    assert_eq!(seconds_to_duration_ms(-1.0), None);
    assert_eq!(seconds_to_duration_ms(f64::NAN), None);
    assert_eq!(seconds_to_duration_ms(0.0), Some(0));
}

#[tokio::test]
async fn memory_pressure_never_aborts_a_leased_process() {
    let client = super::GpuSidecarClient::new();
    let mut lease = client.process.lock().await;
    *lease = Some(idle_process());
    assert!(!client.unload_if_idle().await);
    assert!(lease.as_mut().unwrap().child.try_wait().unwrap().is_none());
    drop(lease);
    assert!(client.unload_if_idle().await);
    assert!(!client.unload_if_idle().await);
}
