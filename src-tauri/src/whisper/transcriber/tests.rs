use super::*;

#[test]
fn batch_and_gap_decodes_reset_history_and_start_at_zero_temperature() {
    // whisper-rs exposes the native fields through Debug but has no getters.
    let mut params = FullParams::new(SamplingStrategy::BeamSearch {
        beam_size: 5,
        patience: -1.0,
    });
    params.set_no_context(false);
    params.set_temperature(0.2);
    params.set_temperature_inc(0.0);
    let (gpu, gap) = payload::prepare_decode(params.clone(), false);
    let (cpu, no_gap) = payload::prepare_decode(params, true);
    assert!(no_gap.is_none());
    for params in [cpu, gpu, gap.unwrap()] {
        let fields = format!("{params:?}");
        assert!(fields.contains("no_context: true,"));
        assert!(fields.contains("temperature: 0.0,"));
        assert!(fields.contains("temperature_inc: 0.2,"));
    }
}

#[test]
#[ignore = "requires a local Whisper model and two distinct German speech clips"]
fn cached_state_preserves_second_take_words_across_different_prior_clips() {
    let model = std::env::var_os("VOICETYPR_TEST_WHISPER_MODEL").unwrap();
    let dir = std::path::PathBuf::from(std::env::var_os("VOICETYPR_TEST_AUDIO_DIR").unwrap());
    let transcriber =
        Transcriber::new(Path::new(&model), false).unwrap_or_else(|_| panic!("model load failed"));
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    assert_eq!(transcriber.backend(), "metal");
    let decode = |name: &str| {
        transcriber
            .transcribe_with_translation(&dir.join(name), Some("de"), false)
            .unwrap_or_else(|_| panic!("clip decode failed"))
    };
    let first = decode("thorsten-00001.wav");
    assert!(transcriber.reusable_state.lock().unwrap().is_some());
    let second = decode("thorsten-00002.wav");
    assert!(!first.is_empty() && !second.is_empty() && first != second);
    drop(transcriber.reusable_state.lock().unwrap().take());
    let fresh = decode("thorsten-00002.wav");
    let repeated = decode("thorsten-00002.wav");
    // Ignore case and punctuation but preserve word boundaries and ordering.
    let words = |text: &str| {
        text.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    assert!(words(&second) == words(&fresh), "fresh-state words differ");
    assert!(
        words(&second) == words(&repeated),
        "prior clip changed words"
    );
}

#[test]
fn in_memory_and_file_preprocessing_are_bit_identical_for_all_i16_values() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut writer = hound::WavWriter::create(
        file.path(),
        hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    let pcm: Vec<_> = (i16::MIN..=i16::MAX).collect();
    for &sample in &pcm {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();
    let capture = voicetypr_speech::SealedCapture::pcm16k_mono(pcm, 0).unwrap();
    let disk =
        Transcriber::prepare_audio(&AudioPayload::File(file.path().to_owned()), || false).unwrap();
    file.close().unwrap();
    let memory = Transcriber::prepare_audio(capture.payload(), || false).unwrap();
    assert_eq!(memory.len(), 65_536);
    assert!(memory
        .iter()
        .map(|s| s.to_bits())
        .eq(disk.iter().map(|s| s.to_bits())));
    assert_eq!(
        Transcriber::prepare_audio(capture.payload(), || true).unwrap_err(),
        "Transcription cancelled"
    );
}

/// CI runs this under Intel SDE as a Haswell (AVX2, no AVX-512) with the
/// smallest English model and JFK's inaugural clip: the production engine
/// path must load and transcribe on a CPU without AVX-512.
#[test]
#[ignore = "requires VOICETYPR_TEST_WHISPER_MODEL and VOICETYPR_TEST_SPEECH_WAV"]
fn engine_transcribes_real_speech() {
    let model = std::env::var("VOICETYPR_TEST_WHISPER_MODEL").expect("set model path");
    let speech = std::env::var("VOICETYPR_TEST_SPEECH_WAV").expect("set speech path");
    let transcriber = Transcriber::new(Path::new(&model), false).unwrap();
    let text = transcriber
        .transcribe_with_translation(Path::new(&speech), Some("en"), false)
        .unwrap();
    assert!(
        text.to_lowercase()
            .contains("ask not what your country can do for you"),
        "{text}"
    );
}

#[test]
fn audio_context_setter_is_only_called_for_explicit_override() {
    let mut calls = Vec::new();
    apply_audio_ctx_override(None, |ctx| calls.push(ctx));
    assert!(calls.is_empty());
    apply_audio_ctx_override(Some(512), |ctx| calls.push(ctx));
    assert_eq!(calls, [512]);
}

#[test]
#[ignore = "requires local large-v3-turbo model and real German audio fixture"]
fn real_german_speech_does_not_repeat_at_default_context() {
    let model = std::env::var_os("VOICETYPR_TEST_WHISPER_MODEL")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            dirs::data_dir().map(|p| p.join("com.ideaplexa.voicetypr/models/large-v3-turbo.bin"))
        });
    let fixture = std::env::var_os("VOICETYPR_TEST_AUDIO_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "/Volumes/1tb-drive/developer/oss/voicetypr-test-audio/de".into())
        .join("thorsten-00008.wav");
    let Some(model) = model.filter(|path| path.is_file()) else {
        eprintln!("Skipping: large-v3-turbo model not found");
        return;
    };
    if !fixture.is_file() {
        eprintln!("Skipping: real German fixture not found");
        return;
    }
    let transcriber = Transcriber::new(&model, false).unwrap();
    let output = transcriber
        .transcribe_with_metadata_with_prompt(&fixture, Some("de"), false, None, None, || false)
        .unwrap();
    let text = output.raw_text.to_lowercase();
    assert_eq!(
        text.matches("mueslis").count() + text.matches("müslis").count(),
        1,
        "{text}"
    );
    assert_eq!(text.matches(['.', '!', '?']).count(), 1, "{text}");
}
fn span(start_cs: i64, end_cs: i64) -> DecodedSpan {
    DecodedSpan {
        text: "x".to_string(),
        start_cs,
        end_cs,
    }
}

fn audio_with_speech(seconds: usize, speech: &[(usize, usize)]) -> Vec<f32> {
    let mut audio = vec![0.0001_f32; seconds * 16_000];
    for &(from, to) in speech {
        for (i, sample) in audio[from * 16_000..to * 16_000].iter_mut().enumerate() {
            *sample = if i % 2 == 0 { 0.2 } else { -0.2 };
        }
    }
    audio
}

#[test]
fn gap_guard_finds_only_long_gaps_with_speech() {
    let audio = audio_with_speech(90, &[(0, 10), (12, 20), (25, 50), (60, 90)]);
    let segments = [
        span(0, 1000),
        span(1200, 2000),
        span(4000, 5000),
        span(6000, 9000),
    ];
    // 10-12 s is a normal pause, 20-40 s holds speech, 50-60 s is silence.
    assert_eq!(speech_gaps(&segments, &audio), vec![(2, 2000, 4000)]);
}

#[test]
fn gap_guard_caps_extra_work() {
    let audio = audio_with_speech(400, &[(0, 400)]);
    let segments: Vec<DecodedSpan> = (0..10).map(|i| span(i * 4000, i * 4000 + 1000)).collect();
    // Each gap is 30 s of speech; two fill the 60 s budget.
    assert_eq!(speech_gaps(&segments, &audio).len(), 2);
    let short: Vec<DecodedSpan> = (0..10).map(|i| span(i * 1000, i * 1000 + 300)).collect();
    assert_eq!(speech_gaps(&short, &audio).len(), GAP_GUARD_MAX_GAPS);
}

#[test]
fn gap_guard_ignores_noise_quieter_than_the_speaker() {
    let mut audio = audio_with_speech(60, &[(0, 10), (40, 60)]);
    for (i, sample) in audio[10 * 16_000..40 * 16_000].iter_mut().enumerate() {
        *sample = if i % 2 == 0 { 0.03 } else { -0.03 };
    }
    assert!(speech_gaps(&[span(0, 1000), span(4000, 6000)], &audio).is_empty());
}

#[test]
fn recovered_segments_land_inside_their_gap() {
    let mut segments = vec![span(0, 1000), span(4000, 5000), span(8000, 9000)];
    let piece = |text: &str, start_cs, end_cs| DecodedSpan {
        text: text.to_string(),
        start_cs,
        end_cs,
    };
    assert!(splice_recovered(
        &mut segments,
        2,
        5000,
        8000,
        vec![piece("b", 100, 4000)]
    ));
    assert!(!splice_recovered(
        &mut segments,
        1,
        1000,
        4000,
        vec![piece(" ", 0, 10)]
    ));
    assert!(splice_recovered(
        &mut segments,
        1,
        1000,
        4000,
        vec![piece("a", -1, 500)]
    ));
    let placed: Vec<(&str, i64, i64)> = segments
        .iter()
        .map(|s| (s.text.as_str(), s.start_cs, s.end_cs))
        .collect();
    assert_eq!(
        placed,
        [
            ("x", 0, 1000),
            ("a", 1000, 1500),
            ("x", 4000, 5000),
            ("b", 5100, 8000),
            ("x", 8000, 9000)
        ]
    );
}

#[test]
fn gap_guard_ignores_unknown_timestamps() {
    let audio = audio_with_speech(60, &[(0, 60)]);
    assert!(speech_gaps(&[span(-1, -1), span(3000, 4000)], &audio).is_empty());
}

#[test]
fn whisper_centiseconds_convert_to_milliseconds() {
    assert_eq!(whisper_centiseconds_to_ms(0), Some(0));
    assert_eq!(whisper_centiseconds_to_ms(150), Some(1_500));
    assert_eq!(whisper_centiseconds_to_ms(-1), None);
}

#[test]
fn native_abort_callback_reads_live_captured_token() {
    use crate::transcription::request::CancellationToken;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    fn invoke<F: Fn() -> bool>(callback: &F) -> bool {
        // SAFETY: the typed callback remains borrowed for this entire call.
        unsafe { whisper_abort_callback::<F>(std::ptr::from_ref(callback).cast_mut().cast()) }
    }

    let flag = Arc::new(AtomicBool::new(false));
    let token = CancellationToken::from_arc(flag.clone());
    let callback = move || token.is_cancelled();
    assert!(!invoke(&callback));
    flag.store(true, Ordering::SeqCst);
    assert!(invoke(&callback));
    flag.store(false, Ordering::SeqCst);
    assert!(!invoke(&callback));
    drop(callback);
    assert_eq!(Arc::strong_count(&flag), 1);
}

#[test]
#[ignore = "requires VOICETYPR_TEST_WHISPER_MODEL pointing to Base English weights"]
fn real_engine_captured_cancellation_and_context_reuse() {
    use crate::transcription::request::CancellationToken;
    use std::sync::{atomic::AtomicBool, Arc};

    let model = std::env::var("VOICETYPR_TEST_WHISPER_MODEL").expect("set model path");
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/audio-files/test-audio.wav");
    let mut reader = hound::WavReader::open(fixture).unwrap();
    assert_eq!(reader.spec().sample_rate, 16000);
    assert_eq!(reader.spec().channels, 1);
    let audio: Vec<f32> = reader
        .samples::<i16>()
        .take(53931)
        .map(|sample| sample.unwrap() as f32 / 32768.0)
        .collect();
    assert_eq!(audio.len(), 53931);
    for use_gpu in [true, false] {
        let mut context_params = WhisperContextParameters::default();
        context_params.use_gpu(use_gpu);
        let context = WhisperContext::new_with_params(&model, context_params).unwrap();
        for cancelled in [false, true, false] {
            let flag = Arc::new(AtomicBool::new(cancelled));
            let token = CancellationToken::from_arc(flag.clone());
            let mut params = FullParams::new(SamplingStrategy::BeamSearch {
                beam_size: 5,
                patience: -1.0,
            });
            params.set_language(Some("en"));
            params.set_n_threads(11);
            params.set_print_progress(false);
            params.set_print_realtime(false);
            let mut state = context.create_state().unwrap();
            let result = full_with_cancel(&mut state, params, &audio, move || token.is_cancelled());
            if cancelled {
                assert!(
                    matches!(result, Err(whisper_rs::WhisperError::GenericError(-6))),
                    "{result:?}"
                );
            } else {
                result.unwrap();
                let text: String = state
                    .as_iter()
                    .map(|segment| segment.to_str_lossy().unwrap().into_owned())
                    .collect();
                assert!(text.to_lowercase().contains("testing"), "{text}");
            }
            assert_eq!(Arc::strong_count(&flag), 1, "callback capture leaked");
        }
    }
}

#[test]
fn test_convert_multichannel_to_mono() {
    // Test 4-channel audio downmixing
    // Simulating interleaved 4-channel audio: [ch1, ch2, ch3, ch4, ch1, ch2, ...]
    let four_channel_audio = vec![
        1.0, 2.0, 3.0, 4.0, // Frame 1: channels 1-4
        5.0, 6.0, 7.0, 8.0, // Frame 2: channels 1-4
        -1.0, -2.0, -3.0, -4.0, // Frame 3: channels 1-4
    ];

    let result = convert_multichannel_to_mono(&four_channel_audio, 4).unwrap();

    // Expected: average of each frame's channels
    // Frame 1: (1+2+3+4)/4 = 2.5
    // Frame 2: (5+6+7+8)/4 = 6.5
    // Frame 3: (-1-2-3-4)/4 = -2.5
    assert_eq!(result.len(), 3);
    assert!((result[0] - 2.5).abs() < 0.001);
    assert!((result[1] - 6.5).abs() < 0.001);
    assert!((result[2] - (-2.5)).abs() < 0.001);
}

#[test]
fn test_convert_stereo_passthrough() {
    // Test that mono audio passes through unchanged
    let mono_audio = vec![1.0, 2.0, 3.0, 4.0];
    let result = convert_multichannel_to_mono(&mono_audio, 1).unwrap();
    assert_eq!(result, mono_audio);
}

#[test]
fn test_convert_invalid_channels() {
    // Test that zero channels returns an error
    let audio = vec![1.0, 2.0];
    let result = convert_multichannel_to_mono(&audio, 0);
    assert!(result.is_err());
}
#[test]
fn attempt_backend_is_none_outside_any_scope() {
    // A failure event emitted without a scoped attempt (the scope wraps
    // the spawned decode future) must observe NO backend — never a
    // previous task's — so the report omits the tag instead of guessing.
    assert_eq!(attempt_backend(), None);
    record_attempt_backend("sidecar"); // no-op: no scope on this task
    assert_eq!(attempt_backend(), None);
}

#[tokio::test]
async fn failed_cold_initialization_records_cpu_fallback() {
    let directory = tempfile::tempdir().unwrap();
    let missing_model = directory.path().join("missing-model.bin");
    // Whisper opens the model before initializing any device. A missing
    // file exercises real initialization failure without GPU/model assets.
    ATTEMPT_BACKEND
        .scope(std::cell::Cell::new(None), async {
            assert!(Transcriber::new(&missing_model, false).is_err());
            // On Apple Silicon the Metal attempt fails first, then CPU;
            // other platforms attempt CPU directly.
            assert_eq!(attempt_backend(), Some("cpu"));
        })
        .await;
    assert_eq!(attempt_backend(), None);
}

#[tokio::test]
async fn failed_unscoped_preload_does_not_change_recording_backend() {
    let directory = tempfile::tempdir().unwrap();
    let missing_model = directory.path().join("missing-model.bin");
    ATTEMPT_BACKEND
        .scope(std::cell::Cell::new(Some("sidecar")), async {
            tokio::spawn(async move {
                assert_eq!(attempt_backend(), None);
                assert!(Transcriber::new(&missing_model, false).is_err());
                assert_eq!(attempt_backend(), None);
            })
            .await
            .unwrap();
            assert_eq!(attempt_backend(), Some("sidecar"));
        })
        .await;
}

#[tokio::test]
async fn concurrent_scoped_attempts_have_isolated_tags() {
    // Two overlapping transcription attempts must never observe each
    // other's backend: the tag is task-local state, not process-global.
    let first = tokio::spawn(ATTEMPT_BACKEND.scope(std::cell::Cell::new(None), async {
        record_attempt_backend("sidecar");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        attempt_backend()
    }));
    let second = tokio::spawn(ATTEMPT_BACKEND.scope(std::cell::Cell::new(None), async {
        record_attempt_backend("cpu");
        attempt_backend()
    }));

    assert_eq!(first.await.unwrap(), Some("sidecar"));
    assert_eq!(second.await.unwrap(), Some("cpu"));
}

#[tokio::test]
async fn scoped_attempt_starts_empty_and_records_before_read() {
    // The scope starts empty; only an actual backend selection records it.
    let outcome = ATTEMPT_BACKEND
        .scope(std::cell::Cell::new(None), async {
            let before = attempt_backend();
            record_attempt_backend("metal");
            (before, attempt_backend())
        })
        .await;
    assert_eq!(outcome, (None, Some("metal")));
}
