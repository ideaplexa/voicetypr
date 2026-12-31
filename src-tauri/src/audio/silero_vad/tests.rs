use super::*;

#[test]
fn cpu_vad_does_not_initialize_metal_in_a_fresh_process() {
    const CHILD: &str = "VOICETYPR_TEST_CPU_VAD_NO_METAL";
    if std::env::var_os(CHILD).is_some() {
        initialize_logging();
        let result = analyze(wav(&[0; 512], 16_000, 1), Duration::from_secs(10));
        assert_eq!(
            result.status,
            if cpu_supported() {
                "complete"
            } else {
                "runtime_unsupported"
            }
        );
        assert!(!METAL_LOGGED.load(std::sync::atomic::Ordering::Relaxed));
        assert!(shutdown_worker(Duration::from_secs(2)));
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "audio::silero_vad::tests::cpu_vad_does_not_initialize_metal_in_a_fresh_process",
        ])
        .env(CHILD, "1")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("CPU VAD child exceeded its deadline");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn native_frame_errors_cannot_turn_zero_filled_probabilities_into_silence() {
    NATIVE_FAILED.set(false);
    observe_native_log(whisper_rs::GGMLLogLevel::Info);
    assert!(runtime::summarize(&[0.0; 512], &[0.0]).is_ok());
    observe_native_log(whisper_rs::GGMLLogLevel::Error);
    assert_eq!(
        runtime::summarize(&[0.0; 512], &[0.0]).err(),
        Some("unavailable")
    );
    NATIVE_FAILED.set(false);
}

#[test]
fn probability_threshold_and_partial_tail_count_only_actual_samples() {
    let samples = vec![0.0_f32; 513];
    for (peak, low) in [(0.2999, true), (0.30, false), (0.91, false)] {
        let summary = runtime::summarize(&samples, &[0.0, peak]).unwrap();
        assert_eq!(summary.low_speech_probability(), Some(low));
    }
    let summary = runtime::summarize(&samples, &[0.0, 1.0]).unwrap();
    assert_eq!(summary.frames, 2);
    assert_eq!(summary.analyzed_ms, 32);
    assert_eq!(summary.speech_ms, 1);
    assert_eq!(summary.probability_mean_milli, 500);
    assert_eq!(summary.probability_max_milli, 1000);
    let summary = runtime::summarize(&samples, &[0.5, 0.49]).unwrap();
    assert_eq!(summary.speech_ms, 32);
    for probabilities in [
        vec![0.0],
        vec![0.0, f32::NAN],
        vec![0.0, f32::INFINITY],
        vec![0.0, -0.01],
        vec![0.0, 1.01],
    ] {
        assert_eq!(
            runtime::summarize(&samples, &probabilities).err(),
            Some("unavailable")
        );
    }
    assert_eq!(runtime::summarize(&[], &[]).err(), Some("empty"));
}

#[test]
fn bundled_ggml_bytes_and_provenance_match_the_runtime_pin() {
    use sha2::{Digest, Sha256};
    let model = include_bytes!("../../../models/silero/ggml-silero-v6.2.0.bin");
    let provenance: serde_json::Value =
        serde_json::from_str(include_str!("../../../models/silero/provenance.json")).unwrap();
    assert_eq!(model.len(), 885_098);
    assert_eq!(hex::encode(Sha256::digest(model)), MODEL_SHA256);
    assert_eq!(provenance["sha256"], MODEL_SHA256);
    assert_eq!(provenance["size_bytes"], model.len());
}

#[test]
fn expired_budget_never_reads_audio_or_loads_runtime() {
    struct NoRead;
    impl Read for NoRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("expired work must not read");
        }
    }
    impl Seek for NoRead {
        fn seek(&mut self, _: std::io::SeekFrom) -> std::io::Result<u64> {
            panic!("expired work must not seek");
        }
    }
    let summary = analyze(NoRead, Duration::ZERO);
    assert_eq!(summary.status, "budget");
    assert_eq!(summary.speech_detected(), None);
    assert_eq!(summary.frames, 0);
}

#[test]
fn incomplete_results_never_claim_silence() {
    for status in [
        "budget",
        "busy",
        "unavailable",
        "too_long",
        "unsupported",
        "runtime_unsupported",
        "empty",
    ] {
        assert_eq!(Summary::skipped(status).speech_detected(), None);
        assert_eq!(Summary::skipped(status).low_speech_probability(), None);
    }
}

fn wav(samples: &[i16], rate: u32, channels: u16) -> std::io::Cursor<Vec<u8>> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    {
        let mut writer = hound::WavWriter::new(
            &mut bytes,
            hound::WavSpec {
                channels,
                sample_rate: rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for sample in samples {
            writer.write_sample(*sample).unwrap();
        }
        writer.finalize().unwrap();
    }
    bytes.set_position(0);
    bytes
}

#[test]
fn raw_audio_keeps_leading_silence_and_partial_tail() {
    let mut samples = vec![0_i16; 16_001];
    samples[16_000] = 4000;
    let input = wav(&samples, 16_000, 1);
    let decoded = runtime::read_wav(input, Instant::now(), Duration::from_secs(10)).unwrap();
    assert_eq!(decoded.len(), 16_001);
    assert_eq!(decoded[16_000], 4000.0 / 32768.0);
    assert!(decoded[..16_000].iter().all(|sample| *sample == 0.0));
}

#[test]
fn block_read_wav_downmixes_stereo_and_rejects_truncated_data() {
    // Stereo: 4 frames of (4000, -2000) -> average 1000 / 32768.0
    let stereo = vec![4000_i16, -2000, 4000, -2000, 4000, -2000, 4000, -2000];
    let decoded = runtime::read_wav(
        wav(&stereo, 16_000, 2),
        Instant::now(),
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(decoded.len(), 4);
    for sample in decoded {
        assert!((sample - (1000.0 / 32768.0)).abs() < 1e-6);
    }

    // Truncate the last 3 bytes of a valid WAV so the data chunk is shorter than its header.
    let mut truncated = wav(&[100_i16; 64], 16_000, 1).into_inner();
    truncated.truncate(truncated.len() - 3);
    assert_eq!(
        runtime::read_wav(
            std::io::Cursor::new(truncated),
            Instant::now(),
            Duration::from_secs(10)
        )
        .err(),
        Some("unavailable")
    );
}

#[test]
fn bundled_model_loads_and_recurrent_state_is_reset_between_takes() {
    initialize_logging();
    let silence = vec![0_i16; 16_001];
    let first = analyze(wav(&silence, 16_000, 1), Duration::from_secs(10));
    if !cpu_supported() {
        assert_eq!(first.status, "runtime_unsupported");
        return;
    }
    let noise = (0..16_000)
        .map(|i| ((i * 7919 % 2000) - 1000) as i16)
        .collect::<Vec<_>>();
    let middle = analyze(wav(&noise, 16_000, 1), Duration::from_secs(10));
    let last = analyze(wav(&silence, 16_000, 1), Duration::from_secs(10));
    assert_eq!(first.status, "complete");
    assert_eq!(middle.status, "complete");
    assert_eq!(last.status, "complete");
    assert_eq!(first.frames, 32);
    assert_eq!(first.low_speech_probability(), Some(true));
    assert_eq!(last.low_speech_probability(), Some(true));
    assert_eq!(first.probability_mean_milli, last.probability_mean_milli);
    assert_eq!(first.probability_max_milli, last.probability_max_milli);
    assert_eq!(first.speech_detected(), Some(false));
    assert_eq!(last.speech_detected(), Some(false));
}

#[test]
fn persistent_worker_reuses_context_and_cleans_up_temp_file_on_shutdown() {
    initialize_logging();
    if !cpu_supported() {
        return;
    }
    let worker = worker::VadWorker::new().expect("spawn persistent VAD worker");
    let silence = vec![0.0_f32; 16_000];
    let first = worker
        .analyze_samples(
            silence.clone(),
            Instant::now(),
            Duration::from_secs(10),
            None,
        )
        .unwrap();
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let probe = worker
            .analyze_samples(
                silence.clone(),
                Instant::now(),
                Duration::from_secs(10),
                Some(f32::MIN_POSITIVE),
            )
            .unwrap();
        assert_eq!(probe.frames, 1, "native probe stops on the first crossing");
    }
    let second = worker
        .analyze_samples(
            silence.clone(),
            Instant::now(),
            Duration::from_secs(10),
            None,
        )
        .unwrap();
    let probs = worker.speech_probabilities(silence).unwrap();

    assert_eq!(first.status, "complete");
    assert_eq!(second.status, "complete");
    assert_eq!(
        second.frames, 32,
        "the next shadow run still measures every frame"
    );
    assert_eq!(first.probability_mean_milli, second.probability_mean_milli);
    assert_eq!(probs.len(), 32);
    assert_eq!(
        worker.init_count(),
        1,
        "repeated analyses must reuse one WhisperVadContext"
    );

    let temp_path = worker
        .model_file_path()
        .expect("worker should track extracted temp model file");
    assert!(
        temp_path.exists(),
        "temp model file should exist while worker is live"
    );

    assert!(
        worker.shutdown(Duration::from_secs(2)),
        "idle persistent VAD worker must drain cleanly"
    );
    assert!(
        !temp_path.exists(),
        "temp model file must be cleaned up when worker exits"
    );
}

#[test]
fn shared_worker_closes_channel_and_drains_even_with_extra_arc_held() {
    initialize_logging();
    if !cpu_supported() {
        return;
    }
    let worker =
        std::sync::Arc::new(worker::VadWorker::new().expect("spawn persistent VAD worker"));
    let extra_holder = std::sync::Arc::clone(&worker);
    let silence = vec![0.0_f32; 16_000];
    assert_eq!(
        extra_holder
            .analyze_samples(
                silence.clone(),
                Instant::now(),
                Duration::from_secs(10),
                None
            )
            .unwrap()
            .status,
        "complete"
    );
    let temp_path = extra_holder
        .model_file_path()
        .expect("worker should track extracted temp model file");
    assert!(temp_path.exists());

    // Simulate shutdown_global_worker while another caller still holds an Arc<VadWorker>.
    let started = Instant::now();
    assert!(
        worker::shutdown_shared_worker(worker, Duration::from_secs(2)),
        "shared worker must close tx and exit promptly instead of waiting out the budget"
    );
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "shared shutdown took {:?}",
        started.elapsed()
    );
    assert!(
        !temp_path.exists(),
        "temp model file must be cleaned up once shared worker exits"
    );
    assert_eq!(
        extra_holder
            .analyze_samples(silence, Instant::now(), Duration::from_secs(10), None)
            .err(),
        Some("unavailable")
    );
}
