use super::*;

const POST_ROLL_MS: u64 = 250;

/// Mono 16 kHz: a 220 Hz tone in each (from_ms, to_ms) span, silence elsewhere.
fn audio(total_ms: u64, bursts: &[(u64, u64)]) -> Vec<f32> {
    (0..ms_samples(total_ms))
        .map(|i| {
            let t_ms = samples_ms(i);
            if bursts.iter().any(|&(a, b)| t_ms >= a && t_ms < b) {
                0.3 * (i as f32 * 220.0 * std::f32::consts::TAU / RATE as f32).sin()
            } else {
                0.0
            }
        })
        .collect()
}

/// Silero stand-in: 0.9 in windows that overlap a burst, 0.01 elsewhere.
fn probabilities(start: usize, end: usize, bursts: &[(u64, u64)]) -> Vec<f32> {
    (start..end)
        .step_by(SILERO_WINDOW)
        .map(|s| {
            let e = s + SILERO_WINDOW;
            let speech = bursts
                .iter()
                .any(|&(a, b)| s < ms_samples(b) && e > ms_samples(a));
            if speech {
                0.9
            } else {
                0.01
            }
        })
        .collect()
}

fn facts(route: Route) -> Facts {
    Facts {
        post_roll_ms: POST_ROLL_MS,
        post_roll_interrupted: false,
        recorder_post_roll_speech: false,
        prep_ms: Some(50),
        release_to_decode_ms: Some(320),
        decode_ms: Some(600),
        route,
    }
}

/// A 1.5 s take released at 1250 ms with the given bursts.
fn record(bursts: &[(u64, u64)], route: Route) -> Record {
    let samples = audio(1500, bursts);
    let cut = ms_samples(1250);
    let start = cut.saturating_sub(SILERO_CONTEXT);
    let probs = probabilities(start, samples.len(), bursts);
    let take = Take {
        samples: &samples,
        cut,
        silero: Some((start, &probs)),
    };
    measure(&take, &facts(route))
}

const KEYS: [&str; 26] = [
    "status",
    "engine",
    "route_class",
    "take_ms",
    "post_roll_ms",
    "post_roll_audio_ms",
    "post_roll_interrupted",
    "last_speech_to_release_ms",
    "last_speech_to_release_level_ms",
    "last_speech_to_release_silero_ms",
    "post_roll_speech",
    "post_roll_speech_level",
    "post_roll_speech_silero",
    "post_roll_speech_recorder",
    "silero_context_ms",
    "prep_ms",
    "release_to_decode_ms",
    "decode_ms",
    "step1_accept",
    "step1_saved_ms",
    "step1_discard_delay_ms",
    "step2",
    "step3_trigger_ms_before_release",
    "step3_saved_ms",
    "step3_false_triggers",
    "runtime_ms",
];

fn assert_numbers_only(value: &serde_json::Value) {
    let object = value.as_object().expect("one JSON object");
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut expected = KEYS.to_vec();
    expected.sort_unstable();
    assert_eq!(keys, expected);
    let closed: [(&str, &[&str]); 3] = [
        (
            "status",
            &[
                "complete",
                "complete_no_silero",
                "busy",
                "unavailable",
                "no_capture",
                "no_release",
                "misaligned",
                "budget",
                "empty",
                "too_long",
                "unsupported",
            ],
        ),
        (
            "engine",
            &["whisper", "parakeet", "cloud", "remote", "none"],
        ),
        (
            "route_class",
            &[
                "builtin",
                "usb",
                "bluetooth",
                "other_wired",
                "other_wireless",
                "virtual",
                "unknown",
            ],
        ),
    ];
    for (key, leaf) in object {
        match leaf {
            serde_json::Value::String(s) => {
                let allowed = closed
                    .iter()
                    .find(|(k, _)| k == key)
                    .unwrap_or_else(|| panic!("{key} holds a string"));
                assert!(allowed.1.contains(&s.as_str()), "{key}={s}");
            }
            serde_json::Value::Array(cells) => {
                assert_eq!(key, "step2");
                for cell in cells {
                    let cell = cell.as_object().expect("step2 cell");
                    assert_eq!(cell.len(), 5);
                    assert!(cell.values().all(|v| v.is_u64() || v.is_boolean()));
                }
            }
            other => assert!(
                other.is_u64() || other.is_boolean() || other.is_null(),
                "{key} is not a number"
            ),
        }
    }
}

#[test]
fn shadow_counter_records_numbers_only() {
    let complete = record(&[(200, 1000)], Route::BuiltIn);
    let line = serde_json::to_value(&complete).unwrap();
    assert_numbers_only(&line);
    assert_eq!(line["step2"].as_array().unwrap().len(), 9);
    // Level windows are 20 ms, Silero's 32 ms: the window holding the burst's end
    // runs to 1024 ms, and the combined figure keeps the later, shorter gap.
    assert_eq!(line["last_speech_to_release_level_ms"], 250);
    assert_eq!(line["last_speech_to_release_silero_ms"], 226);
    assert_eq!(line["last_speech_to_release_ms"], 226);
    for status in ["busy", "misaligned", "no_release"] {
        assert_numbers_only(&serde_json::to_value(Record::skipped(status)).unwrap());
    }
    assert_eq!(engine_class("soniox"), "cloud");
    assert_eq!(engine_class("whisper"), "whisper");
}

#[test]
fn shadow_counter_off_by_default_changes_nothing() {
    let generation = 0x7a11_0001;
    note_microphone(generation, Some("Mic"));
    released(generation, Instant::now());
    prepared(generation, Duration::from_millis(5));
    decoded(generation, Instant::now());
    assert!(inputs(generation, Context::new(None, None, "whisper")).is_none());
    assert!(PENDING
        .lock()
        .unwrap()
        .iter()
        .all(|t| t.generation != generation));

    let armed = 0x7a11_0002;
    arm(armed);
    prepared(armed, Duration::from_millis(5));
    let taken = inputs(armed, Context::new(None, None, "parakeet")).expect("armed take");
    assert_eq!(taken.timings.prep_ms, Some(5));
    assert!(inputs(armed, Context::new(None, None, "parakeet")).is_none());
}

#[test]
fn shadow_tail_with_speech_marks_speculation_invalid() {
    // Speech runs into the post-roll: it starts 10 ms after the release.
    let tail = record(&[(200, 1000), (1260, 1460)], Route::BuiltIn);
    assert_eq!(tail.post_roll_speech, Some(true));
    assert_eq!(tail.step1_accept, Some(false));
    assert_eq!(tail.step1_saved_ms, Some(0));
    assert_eq!(tail.step3_saved_ms, Some(0));
    assert_eq!(tail.step3_trigger_ms_before_release, None);
    assert!(tail
        .step2
        .iter()
        .all(|c| !c.end_early && c.saved_ms == 0 && !c.lost_speech));
    // 50 ms preparation + 600 ms decode outlast the 250 ms post-roll.
    assert_eq!(tail.step1_discard_delay_ms, Some(400));

    // The recorder's own flag vetoes the speculation on its own.
    let samples = audio(1500, &[(200, 1000)]);
    let cut = ms_samples(1250);
    let probs = probabilities(0, samples.len(), &[(200, 1000)]);
    let take = Take {
        samples: &samples,
        cut,
        silero: Some((0, &probs)),
    };
    let mut vetoed = facts(Route::BuiltIn);
    vetoed.recorder_post_roll_speech = true;
    let vetoed = measure(&take, &vetoed);
    assert_eq!(vetoed.step1_accept, Some(false));
    assert_eq!(vetoed.step1_saved_ms, Some(0));

    // A quiet tail is accepted and saves the overlap.
    let quiet = record(&[(200, 1000)], Route::BuiltIn);
    assert_eq!(quiet.step1_accept, Some(true));
    assert_eq!(quiet.step1_saved_ms, Some(POST_ROLL_MS));
    assert_eq!(quiet.step1_discard_delay_ms, Some(0));
    // Last speech 250 ms before the release: no 400 ms pause, step 3 adds nothing.
    assert_eq!(quiet.step3_saved_ms, quiet.step1_saved_ms);

    // Speech that starts after a step-2 floor is counted as lost, not saved silently.
    let late = record(&[(200, 1000), (1420, 1490)], Route::BuiltIn);
    assert!(late
        .step2
        .iter()
        .filter(|c| c.end_early)
        .all(|c| c.lost_speech));
    assert!(late.step2.iter().any(|c| c.lost_speech));

    // Without a proven short-latency route the post-roll is never cut.
    let bluetooth = record(&[(200, 1000)], Route::Bluetooth);
    assert!(bluetooth.step2.iter().all(|c| !c.end_early));
}

#[test]
fn shadow_never_touches_recorder_callback_or_stop_join() {
    for (name, source) in [
        ("recorder", include_str!("recorder.rs")),
        ("recorder_control", include_str!("recorder_control.rs")),
        ("recorder_metrics", include_str!("recorder_metrics.rs")),
        ("recorder_stream", include_str!("recorder_stream.rs")),
        ("recorder_writer", include_str!("recorder_writer.rs")),
    ] {
        let lower = source.to_lowercase();
        for forbidden in [
            "tail_shadow",
            "silero_vad",
            "vad_shadow",
            "eager_final",
            "overlap",
        ] {
            assert!(!lower.contains(forbidden), "{name} references {forbidden}");
        }
    }
    let recorder = include_str!("recorder.rs");
    let control = include_str!("recorder_control.rs");
    // The one recorder change is a read-only snapshot taken on the recorder
    // thread when post-roll begins, never in the callback.
    assert_eq!(
        recorder
            .matches("samples_at_post_roll_start.store(")
            .count(),
        0
    );
    assert_eq!(
        control.matches("samples_at_post_roll_start.store(").count(),
        1
    );
    // On the dictation path every hook runs after the recorder's stop returned.
    let audio = include_str!("../commands/audio_stop_exec/execution.rs");
    let stop = audio
        .find("recorder.stop_recording_with_post_roll(")
        .expect("stop call");
    let hooks: Vec<usize> = audio
        .match_indices("tail_shadow::")
        .map(|(i, _)| i)
        .collect();
    assert!(!hooks.is_empty());
    assert!(hooks.iter().all(|&i| i > stop));
}

fn tone(total_ms: u64, bursts: &[(u64, u64, f32)]) -> Vec<f32> {
    (0..ms_samples(total_ms))
        .map(|i| {
            let t_ms = samples_ms(i);
            bursts
                .iter()
                .find(|&&(a, b, _)| t_ms >= a && t_ms < b)
                .map_or(0.0, |&(_, _, amp)| {
                    amp * (i as f32 * 220.0 * std::f32::consts::TAU / RATE as f32).sin()
                })
        })
        .collect()
}

fn flagged_facts() -> Facts {
    let mut flagged = facts(Route::BuiltIn);
    flagged.recorder_post_roll_speech = true;
    flagged
}

fn measure_with(samples: &[f32], cut_ms: u64, probs: &[f32], facts: &Facts) -> Record {
    let take = Take {
        samples,
        cut: ms_samples(cut_ms),
        silero: Some((0, probs)),
    };
    measure(&take, facts)
}

#[test]
fn step2_grid_ends_early_only_on_positive_quiet() {
    // Last speech 226 ms before the release: only the 150 ms gap qualifies.
    let quiet = record(&[(200, 1000)], Route::BuiltIn);
    let saved: Vec<(u64, u64, bool, bool, u64)> = quiet
        .step2
        .iter()
        .map(|c| (c.gap_ms, c.floor_ms, c.end_early, c.lost_speech, c.saved_ms))
        .collect();
    assert_eq!(
        saved,
        vec![
            (150, 50, true, false, 200),
            (150, 100, true, false, 150),
            (150, 150, true, false, 100),
            (250, 50, false, false, 0),
            (250, 100, false, false, 0),
            (250, 150, false, false, 0),
            (400, 50, false, false, 0),
            (400, 100, false, false, 0),
            (400, 150, false, false, 0),
        ]
    );

    // A word after the floor that only the recorder's gate saw: the decision
    // at the floor could not know it, so the cells still end early and the
    // word is counted as lost.
    let samples = audio(1500, &[(200, 1000)]);
    let probs = probabilities(0, samples.len(), &[(200, 1000)]);
    let mut flagged = facts(Route::BuiltIn);
    flagged.recorder_post_roll_speech = true;
    let flagged = measure_with(&samples, 1250, &probs, &flagged);
    let cells: Vec<(bool, bool)> = flagged
        .step2
        .iter()
        .take(3)
        .map(|c| (c.end_early, c.lost_speech))
        .collect();
    assert_eq!(cells, vec![(true, true); 3]);
    assert_eq!(flagged.step1_accept, Some(false));

    // A loud word starting 70 ms after the release, with the recorder flag
    // set: the 50 ms floor ends early and loses it; the longer floors see it.
    let late = audio(1500, &[(200, 1000), (1320, 1400)]);
    let probs = probabilities(0, late.len(), &[(200, 1000), (1320, 1400)]);
    let late = measure_with(&late, 1250, &probs, &flagged_facts());
    let g150: Vec<(bool, bool, u64)> = late
        .step2
        .iter()
        .take(3)
        .map(|c| (c.end_early, c.lost_speech, c.saved_ms))
        .collect();
    assert_eq!(
        g150,
        vec![(true, true, 200), (false, false, 0), (false, false, 0)]
    );

    // Silero between 0.3 and 0.5 is not speech but not quiet either.
    let mut unsure = probabilities(0, samples.len(), &[(200, 1000)]);
    // Windows 34-41 cover 1088-1344 ms, around the release at 1250 ms.
    unsure[34..42].fill(0.4);
    let unsure = measure_with(&samples, 1250, &unsure, &facts(Route::BuiltIn));
    assert_eq!(unsure.step1_accept, Some(true));
    assert!(unsure.step2.iter().all(|c| !c.end_early));

    // A soft word in the tail, more than 24 dB below the peak (28.5 dB) but
    // above the absolute ceiling, is speech.
    let soft = tone(1500, &[(200, 1000, 0.3), (1300, 1400, 0.0113)]);
    let probs = probabilities(0, soft.len(), &[(200, 1000)]);
    let soft = measure_with(&soft, 1250, &probs, &facts(Route::BuiltIn));
    assert_eq!(soft.post_roll_speech_level, Some(true));
    assert_eq!(soft.step1_accept, Some(false));
    assert!(soft
        .step2
        .iter()
        .filter(|c| c.end_early)
        .all(|c| c.lost_speech));
}

#[test]
fn interrupted_post_roll_saves_only_the_audio_recorded() {
    // 60 ms of audio after the release, against a 250 ms configured wait.
    let samples = audio(1310, &[(200, 1000)]);
    let probs = probabilities(0, samples.len(), &[(200, 1000)]);
    let mut interrupted = facts(Route::BuiltIn);
    interrupted.post_roll_interrupted = true;
    let record = measure_with(&samples, 1250, &probs, &interrupted);
    assert_eq!(record.post_roll_ms, Some(POST_ROLL_MS));
    assert_eq!(record.post_roll_audio_ms, Some(60));
    assert_eq!(record.step1_saved_ms, Some(60));
    assert_eq!(record.step3_saved_ms, Some(60));
    let cells: Vec<u64> = record.step2.iter().map(|c| c.saved_ms).collect();
    assert_eq!(cells, vec![10, 0, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn step3_triggers_at_a_long_pause_and_counts_false_starts() {
    let long_pause = record(&[(100, 350)], Route::BuiltIn);
    let gap = long_pause.last_speech_to_release_ms.unwrap();
    assert!((890..=900).contains(&gap), "gap {gap}");
    assert_eq!(long_pause.step3_trigger_ms_before_release, Some(gap - 400));
    // Work (650 ms) is the limit, not post-roll + gap - 400.
    assert_eq!(long_pause.step3_saved_ms, Some(650));
    assert_eq!(long_pause.step1_saved_ms, Some(POST_ROLL_MS));

    let two = record(&[(100, 300), (900, 1000)], Route::BuiltIn);
    assert_eq!(two.step3_false_triggers, Some(1));
    assert_eq!(two.step3_trigger_ms_before_release, None);
}

#[test]
fn missing_silero_is_its_own_status() {
    let samples = audio(1500, &[(200, 1000)]);
    let take = Take {
        samples: &samples,
        cut: ms_samples(1250),
        silero: None,
    };
    let record = measure(&take, &facts(Route::BuiltIn));
    assert_eq!(record.status, "complete_no_silero");
    assert_eq!(record.step1_accept, Some(false));
    assert!(record.step2.iter().all(|c| !c.end_early));
}

fn capture(frames: u64, channels: u16, release_frames: Option<u64>) -> CaptureAudioMetrics {
    CaptureAudioMetrics {
        sample_count: frames * u64::from(channels),
        start_to_first_audio_ms: None,
        duration_ms: frames * 1000 / 48_000,
        rms: 0.0,
        peak: 0.0,
        max_window_rms: 0.0,
        ms_above_rms_floor: 0,
        windows_above_rms_floor: 0,
        sample_rate: 48_000,
        channels,
        speech_detected: true,
        post_roll_ms: POST_ROLL_MS,
        post_roll_interrupted: false,
        post_roll_speech_detected: false,
        samples_at_post_roll_start: release_frames.map(|f| f * u64::from(channels)),
    }
}

fn stereo_wav(frames: u32) -> std::io::Cursor<Vec<u8>> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(&mut cursor, spec).unwrap();
    for i in 0..frames {
        let s = ((i as f32 * 0.05).sin() * 8_000.0) as i16;
        writer.write_sample(s).unwrap();
        writer.write_sample(s).unwrap();
    }
    writer.finalize().unwrap();
    cursor
}

fn load_with(
    capture: Option<CaptureAudioMetrics>,
    wav: &mut std::io::Cursor<Vec<u8>>,
) -> Result<Loaded, &'static str> {
    let inputs = Inputs {
        timings: Timings::default(),
        context: Context::new(capture, None, "whisper"),
    };
    load(&inputs, wav, Instant::now(), |s| {
        Ok(Some(vec![0.01; s.len().div_ceil(SILERO_WINDOW)]))
    })
}

#[test]
fn load_places_the_cut_from_interleaved_counts() {
    // 1.5 s of stereo 48 kHz, released at 1.25 s.
    let mut wav = stereo_wav(72_000);
    let loaded = load_with(Some(capture(72_000, 2, Some(60_000))), &mut wav).unwrap();
    assert_eq!(loaded.cut, ms_samples(1250));
    assert_eq!(loaded.silero_start, 0);
    assert!(loaded.samples.len().abs_diff(ms_samples(1500)) <= 16);
    assert_eq!(
        loaded.probabilities.as_ref().map(Vec::len),
        Some(loaded.samples.len().div_ceil(SILERO_WINDOW))
    );

    let mut wav = stereo_wav(72_000);
    assert_eq!(
        load_with(Some(capture(72_001, 2, Some(60_000))), &mut wav).err(),
        Some("misaligned")
    );
    let mut wav = stereo_wav(72_000);
    assert_eq!(
        load_with(Some(capture(72_000, 1, Some(60_000))), &mut wav).err(),
        Some("misaligned")
    );
    let mut wav = stereo_wav(72_000);
    assert_eq!(
        load_with(Some(capture(72_000, 2, None)), &mut wav).err(),
        Some("no_release")
    );
    let mut wav = stereo_wav(72_000);
    assert_eq!(load_with(None, &mut wav).err(), Some("no_capture"));

    let inputs = Inputs {
        timings: Timings::default(),
        context: Context::new(Some(capture(72_000, 2, Some(60_000))), None, "whisper"),
    };
    let mut wav = stereo_wav(72_000);
    assert_eq!(
        load(&inputs, &mut wav, Instant::now(), |_| Err("quit")).err(),
        Some("quit")
    );
}

#[test]
fn transport_codes_map_to_route_classes() {
    let code = |c: &[u8; 4]| u32::from_be_bytes(*c);
    assert_eq!(route_for_transport(code(b"bltn")), Route::BuiltIn);
    assert_eq!(route_for_transport(code(b"usb ")), Route::Usb);
    assert_eq!(route_for_transport(code(b"blue")), Route::Bluetooth);
    assert_eq!(route_for_transport(code(b"blea")), Route::Bluetooth);
    assert_eq!(route_for_transport(code(b"grup")), Route::Virtual);
    assert_eq!(route_for_transport(code(b"pci ")), Route::OtherWired);
    assert_eq!(route_for_transport(code(b"thun")), Route::OtherWired);
    for long_or_unknown in [b"1394", b"hdmi", b"dprt", b"eavb", b"ccwd"] {
        assert_eq!(route_for_transport(code(long_or_unknown)), Route::Unknown);
    }
    assert!(Route::OtherWired.short_latency());
    assert_eq!(route_for_transport(0), Route::Unknown);
    assert!(!Route::Bluetooth.short_latency());
    assert!(Route::BuiltIn.short_latency());
}
