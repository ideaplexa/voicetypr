use std::ffi::{c_char, CStr, CString};
use std::path::PathBuf;
use std::ptr;

use serde_json::{json, Value};

use crate::wav::{decode_wav_bytes_16k_mono, normalize_pcm_to_16k, WavError};
use crate::{
    voicetypr_asr_close, voicetypr_asr_detect_language_wav, voicetypr_asr_open,
    voicetypr_asr_stream_close, voicetypr_asr_stream_feed, voicetypr_asr_stream_finish,
    voicetypr_asr_stream_start, voicetypr_asr_transcribe_pcm, voicetypr_asr_transcribe_wav,
    voicetypr_core_string_free, VoicetyprAsrHandle, VoicetyprAsrStreamHandle,
};

fn take_envelope(ptr: *mut c_char) -> Value {
    assert!(!ptr.is_null(), "FFI returned NULL envelope");
    // SAFETY: pointer was allocated by this library as a NUL-terminated UTF-8 string.
    let raw = unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .expect("FFI returned non-UTF-8")
        .to_owned();
    unsafe { voicetypr_core_string_free(ptr) };
    serde_json::from_str(&raw).expect("FFI returned invalid JSON")
}

fn cstr(value: &Value) -> CString {
    CString::new(value.to_string()).expect("valid JSON string")
}

fn make_wav_16bit(
    sample_rate: u32,
    channels: u16,
    samples: &[i16],
    with_list_chunk: bool,
) -> Vec<u8> {
    let mut data_bytes = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        data_bytes.extend_from_slice(&s.to_le_bytes());
    }
    let byte_rate = sample_rate * u32::from(channels) * 2;
    let block_align = channels * 2;

    let mut body = Vec::new();
    body.extend_from_slice(b"WAVE");
    // fmt chunk
    body.extend_from_slice(b"fmt ");
    body.extend_from_slice(&16u32.to_le_bytes());
    body.extend_from_slice(&1u16.to_le_bytes()); // PCM
    body.extend_from_slice(&channels.to_le_bytes());
    body.extend_from_slice(&sample_rate.to_le_bytes());
    body.extend_from_slice(&byte_rate.to_le_bytes());
    body.extend_from_slice(&block_align.to_le_bytes());
    body.extend_from_slice(&16u16.to_le_bytes());

    if with_list_chunk {
        // Odd-sized metadata chunk to verify word-alignment padding handling.
        let meta = b"INFOISFTLavf5";
        body.extend_from_slice(b"LIST");
        body.extend_from_slice(&(meta.len() as u32).to_le_bytes());
        body.extend_from_slice(meta);
        if meta.len() % 2 == 1 {
            body.push(0);
        }
    }

    body.extend_from_slice(b"data");
    body.extend_from_slice(&(data_bytes.len() as u32).to_le_bytes());
    body.extend_from_slice(&data_bytes);

    let mut wav = Vec::with_capacity(8 + body.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(body.len() as u32).to_le_bytes());
    wav.extend_from_slice(&body);
    wav
}

#[test]
fn wav_decoder_handles_list_chunks_stereo_and_resample() {
    // 48 kHz stereo: 480 frames = 10 ms -> 160 samples at 16 kHz.
    let mut stereo = Vec::with_capacity(480 * 2);
    for _ in 0..480 {
        stereo.push(16384i16); // +0.5
        stereo.push(0i16); //  0.0 -> mono average = +0.25
    }
    let wav = make_wav_16bit(48_000, 2, &stereo, true);
    let decoded = decode_wav_bytes_16k_mono(&wav).expect("valid wav");
    assert_eq!(decoded.samples_16k.len(), 160);
    assert_eq!(decoded.duration_ms, 10);
    for &v in &decoded.samples_16k {
        assert!((v - 0.25).abs() < 0.01, "expected ~0.25, got {v}");
    }
}

#[test]
fn wav_decoder_rejects_malformed_and_sanitizes_pcm() {
    assert_eq!(
        decode_wav_bytes_16k_mono(b"not a wav").unwrap_err(),
        WavError::InvalidAudio
    );
    assert_eq!(
        normalize_pcm_to_16k(&[0.0], 1000).unwrap_err(),
        WavError::InvalidAudio
    );
    let norm = normalize_pcm_to_16k(&[f32::NAN, f32::INFINITY, 2.5, -3.0], 16_000).unwrap();
    assert_eq!(norm.samples_16k, vec![0.0, 0.0, 1.0, -1.0]);
}

#[test]
fn asr_ffi_null_and_privacy_safe_error_codes() {
    // Safe NULL close no-ops.
    unsafe {
        voicetypr_asr_close(ptr::null_mut());
        voicetypr_asr_stream_close(ptr::null_mut());
    }

    // NULL out_handle rejected cleanly.
    let env = take_envelope(unsafe { voicetypr_asr_open(ptr::null(), ptr::null_mut()) });
    assert_eq!(env, json!({"ok": false, "error": "null_handle"}));

    // NULL config initializes *out_handle to NULL.
    let mut handle: *mut VoicetyprAsrHandle = ptr::dangling_mut::<VoicetyprAsrHandle>();
    let env = take_envelope(unsafe { voicetypr_asr_open(ptr::null(), &mut handle) });
    assert!(handle.is_null());
    assert_eq!(env, json!({"ok": false, "error": "null_input"}));

    // Missing model path must NOT leak the path into the error string.
    let secret_path = "/Users/private-canary-path/super-secret-model.tzf";
    let bad_cfg = cstr(&json!({
        "model_path": secret_path,
        "vad_path": "/Users/private-canary-path/vad.onnx",
        "beam_size": 2,
        "threads": 2
    }));
    let env = take_envelope(unsafe { voicetypr_asr_open(bad_cfg.as_ptr(), &mut handle) });
    assert!(handle.is_null());
    assert_eq!(env, json!({"ok": false, "error": "model_load_failed"}));
    assert!(!env.to_string().contains("private-canary-path"));

    // Invalid beam / threads rejected before touching disk.
    let bad_beam = cstr(&json!({
        "model_path": "x.tzf",
        "vad_path": "v.onnx",
        "beam_size": 99
    }));
    let env = take_envelope(unsafe { voicetypr_asr_open(bad_beam.as_ptr(), &mut handle) });
    assert_eq!(env, json!({"ok": false, "error": "invalid_config"}));

    // NULL handles on all operational entry points.
    let req = cstr(&json!({"wav_path": "nope.wav"}));
    assert_eq!(
        take_envelope(unsafe { voicetypr_asr_transcribe_wav(ptr::null_mut(), req.as_ptr()) }),
        json!({"ok": false, "error": "null_handle"})
    );
    assert_eq!(
        take_envelope(unsafe {
            voicetypr_asr_transcribe_pcm(ptr::null_mut(), ptr::null(), 0, ptr::null())
        }),
        json!({"ok": false, "error": "null_handle"})
    );
    assert_eq!(
        take_envelope(unsafe { voicetypr_asr_detect_language_wav(ptr::null_mut(), req.as_ptr()) }),
        json!({"ok": false, "error": "null_handle"})
    );

    let mut stream: *mut VoicetyprAsrStreamHandle = ptr::dangling_mut::<VoicetyprAsrStreamHandle>();
    assert_eq!(
        take_envelope(unsafe {
            voicetypr_asr_stream_start(ptr::null_mut(), ptr::null(), &mut stream)
        }),
        json!({"ok": false, "error": "null_handle"})
    );
    assert!(stream.is_null());
    assert_eq!(
        take_envelope(unsafe { voicetypr_asr_stream_feed(ptr::null_mut(), ptr::null(), 0) }),
        json!({"ok": false, "error": "null_handle"})
    );
    assert_eq!(
        take_envelope(unsafe { voicetypr_asr_stream_finish(ptr::null_mut()) }),
        json!({"ok": false, "error": "null_handle"})
    );
}

#[test]
fn asr_ffi_end_to_end_when_local_bn_models_cached() {
    let cache = std::env::var("HOME")
        .map(|h| PathBuf::from(h).join(".cache/voicetypr-tinyasr-spike"))
        .unwrap_or_default();
    let bn_path = cache.join("bn.tzf");
    let vad_path = cache.join("silero_vad.onnx");
    let lid_path = cache.join("tinylid.bin");
    if !bn_path.exists() || !vad_path.exists() || !lid_path.exists() {
        return;
    }

    let mut handle: *mut VoicetyprAsrHandle = ptr::null_mut();
    let open_cfg = cstr(&json!({
        "model_path": bn_path.to_string_lossy(),
        "vad_path": vad_path.to_string_lossy(),
        "lid_path": lid_path.to_string_lossy(),
        "threads": 2,
        "beam_size": 2,
        "context_phrases": ["GitHub", "NestJS"],
        "context_score": 1.0
    }));
    let env = take_envelope(unsafe { voicetypr_asr_open(open_cfg.as_ptr(), &mut handle) });
    assert_eq!(env["ok"], true, "open failed: {env}");
    assert!(!handle.is_null());
    assert_eq!(env["data"]["languages"], json!(["bn"]));
    assert_eq!(env["data"]["has_lid"], true);
    assert_eq!(env["data"]["beam_size"], 2);

    // PCM silence at 48 kHz -> clean empty result, no errors.
    let silence_48k = vec![0.0f32; 48_000];
    let pcm_req = cstr(&json!({"sample_rate": 48_000, "language": "bn"}));
    let env = take_envelope(unsafe {
        voicetypr_asr_transcribe_pcm(
            handle,
            silence_48k.as_ptr(),
            silence_48k.len(),
            pcm_req.as_ptr(),
        )
    });
    assert_eq!(env["ok"], true);
    assert_eq!(env["data"]["text"], "");
    assert_eq!(env["data"]["duration_ms"], 1000);

    // Unsupported language rejected cleanly.
    let bad_lang = cstr(&json!({"language": "xx-does-not-exist"}));
    let env = take_envelope(unsafe {
        voicetypr_asr_transcribe_pcm(handle, silence_48k.as_ptr(), 16_000, bad_lang.as_ptr())
    });
    assert_eq!(env, json!({"ok": false, "error": "unsupported_language"}));

    // Optional real Bangla clip regression test (verifies beam_tdt fix at beam=4!).
    if let Ok(wav_path) = std::env::var("TINYASR_TEST_BN_WAV") {
        let wav_req = cstr(&json!({
            "wav_path": wav_path,
            "language": "auto",
            "beam_size": 4,
            "lid_candidates": ["en", "bn", "hi"]
        }));
        let env = take_envelope(unsafe { voicetypr_asr_transcribe_wav(handle, wav_req.as_ptr()) });
        assert_eq!(env["ok"], true, "transcribe_wav failed: {env}");
        assert_eq!(env["data"]["language"], "bn");
        assert_eq!(env["data"]["detected_language"], "bn");
        let words = env["data"]["words"].as_array().expect("words array");
        assert!(
            words.len() >= 70,
            "expected >=70 words on 30s Bangla clip at beam=4 (beam_tdt regression), got {}",
            words.len()
        );

        let lid_req = cstr(&json!({
            "wav_path": wav_path,
            "candidates": ["en", "bn", "hi"],
            "exact": false
        }));
        let lid_env =
            take_envelope(unsafe { voicetypr_asr_detect_language_wav(handle, lid_req.as_ptr()) });
        assert_eq!(lid_env["ok"], true);
        assert_eq!(lid_env["data"]["language"], "bn");
    }

    // Stream lifecycle: close parent handle BEFORE stream feed/finish/close to prove
    // Arc<AsrEngine> prevents use-after-free when host & stream drop out of order.
    let mut stream: *mut VoicetyprAsrStreamHandle = ptr::null_mut();
    let stream_cfg = cstr(&json!({"language": "bn", "beam_size": 2, "low_cpu": true}));
    let env = take_envelope(unsafe {
        voicetypr_asr_stream_start(handle, stream_cfg.as_ptr(), &mut stream)
    });
    assert_eq!(env["ok"], true);
    assert!(!stream.is_null());

    // Close parent handle while stream is still live!
    unsafe { voicetypr_asr_close(handle) };

    let silence_16k = vec![0.0f32; 3200];
    let feed_env = take_envelope(unsafe {
        voicetypr_asr_stream_feed(stream, silence_16k.as_ptr(), silence_16k.len())
    });
    assert_eq!(feed_env["ok"], true);

    let fin_env = take_envelope(unsafe { voicetypr_asr_stream_finish(stream) });
    assert_eq!(fin_env["ok"], true);

    // Second finish returns stream_finished cleanly.
    let fin2_env = take_envelope(unsafe { voicetypr_asr_stream_finish(stream) });
    assert_eq!(fin2_env, json!({"ok": false, "error": "stream_finished"}));

    unsafe { voicetypr_asr_stream_close(stream) };
}

#[test]
fn c_header_declares_every_exported_asr_symbol() {
    let source = include_str!("asr.rs");
    let marker = "extern \"C\" fn ";
    let mut exported: Vec<String> = Vec::new();
    let mut rest = source;
    while let Some(index) = rest.find(marker) {
        let after = &rest[index + marker.len()..];
        let name: String = after
            .chars()
            .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
            .collect();
        if name.starts_with("voicetypr_asr_") {
            exported.push(name);
        }
        rest = after;
    }
    exported.sort();
    exported.dedup();
    assert_eq!(
        exported.len(),
        9,
        "unexpected asr export list: {exported:?}"
    );

    let header = include_str!("../include/voicetypr_core.h");
    for sym in &exported {
        assert!(
            header.contains(&format!("{sym}(")),
            "header missing declaration for {sym}"
        );
    }
}

#[test]
fn default_context_score_and_banglish_auto_lid_guard() {
    use crate::asr::{
        choose_auto_language, resolve_auto_language, DEFAULT_CONTEXT_SCORE, MIN_AUTO_LID_PROB,
    };

    assert_eq!(std::hint::black_box(DEFAULT_CONTEXT_SCORE), 1.8);
    assert_eq!(std::hint::black_box(MIN_AUTO_LID_PROB), 0.55);

    // Loaded `bn.tzf` with low-confidence Banglish LID `("en", 0.3586)`: keeps `"bn"` and suppresses
    // low-confidence cross-pack `detected_language` override while reporting `detected_prob`.
    let bn_langs = vec![String::from("bn")];
    let bn_cands = vec![String::from("en"), String::from("bn")];
    let (chosen, det_lang, det_prob) = choose_auto_language(
        &bn_langs,
        Some(&bn_cands),
        Some((String::from("en"), 0.3586)),
        &[("en", 0.3586), ("bn", 0.34)],
    )
    .expect("bn eligible");
    assert_eq!(chosen, "bn");
    assert_eq!(det_lang, None);
    assert_eq!(det_prob, Some(0.3586));

    // High-confidence English (`0.93 >= 0.55`) on `bn.tzf` keeps `"bn"` for this handle while surfacing
    // `detected_language: Some("en")` so a mobile host can switch packs intentionally.
    let (chosen_hi, det_hi, prob_hi) = choose_auto_language(
        &bn_langs,
        Some(&bn_cands),
        Some((String::from("en"), 0.93)),
        &[("en", 0.93)],
    )
    .expect("bn eligible");
    assert_eq!(chosen_hi, "bn");
    assert_eq!(det_hi.as_deref(), Some("en"));
    assert_eq!(prob_hi, Some(0.93));

    // Multilingual `en-ru-uk` / `en-fa` packs: low-confidence English (`0.54` / `0.40`) MUST retain `"en"`
    // (never picking unrelated `"ru"` or `"fa"`!), and caller `lid_candidates` are strictly respected.
    let tri_langs = vec![String::from("en"), String::from("ru"), String::from("uk")];
    assert_eq!(
        choose_auto_language(
            &tri_langs,
            None,
            Some((String::from("en"), 0.54)),
            &[("en", 0.54), ("ru", 0.25)]
        )
        .unwrap()
        .0,
        "en"
    );
    let ru_uk_only = vec![String::from("ru"), String::from("uk")];
    assert_eq!(
        choose_auto_language(
            &tri_langs,
            Some(&ru_uk_only),
            Some((String::from("en"), 0.40)),
            &[("en", 0.40), ("ru", 0.35)]
        )
        .unwrap()
        .0,
        "ru"
    );
    let bi_langs = vec![String::from("en"), String::from("fa")];
    assert_eq!(
        choose_auto_language(
            &bi_langs,
            None,
            Some((String::from("en"), 0.40)),
            &[("en", 0.40), ("fa", 0.30)]
        )
        .unwrap()
        .0,
        "en"
    );

    // Bilingual pack containing `["en", "bn"]` with Banglish (`bn` in top-3 @ 0.34) routes to `"bn"`.
    let en_bn_langs = vec![String::from("en"), String::from("bn")];
    assert_eq!(
        choose_auto_language(
            &en_bn_langs,
            None,
            Some((String::from("en"), 0.3586)),
            &[("en", 0.3586), ("bn", 0.34)]
        )
        .unwrap()
        .0,
        "bn"
    );

    // No-LID fallback (`lid == None`) MUST also filter by `lid_candidates` (picking `"ru"` / `"uk"`,
    // never falling back to unrestricted primary `"en"`!).
    assert_eq!(
        resolve_auto_language(&tri_langs, None, &[], Some(&ru_uk_only)),
        Ok((String::from("ru"), None, None))
    );
    let uk_first = vec![String::from("uk"), String::from("ru")];
    assert_eq!(
        resolve_auto_language(&tri_langs, None, &[], Some(&uk_first)),
        Ok((String::from("uk"), None, None))
    );

    // Disjoint `lid_candidates` / pack intersection (`["fr", "de"]` against `["en", "ru", "uk"]`)
    // MUST fail cleanly with `"unsupported_language"` instead of escaping `lid_candidates` to `"en"`.
    let disjoint = vec![String::from("fr"), String::from("de")];
    assert_eq!(
        choose_auto_language(
            &tri_langs,
            Some(&disjoint),
            Some((String::from("en"), 0.92)),
            &[("en", 0.92)]
        ),
        Err("unsupported_language")
    );
    assert_eq!(
        resolve_auto_language(&tri_langs, None, &[], Some(&disjoint)),
        Err("unsupported_language")
    );
}

#[test]
fn stream_auto_language_follows_the_batch_rules() {
    use crate::asr::stream_start_language;

    let langs = |codes: &[&str]| -> Vec<String> { codes.iter().map(|c| c.to_string()).collect() };
    let pack = langs(&["en", "ru", "uk"]);

    // Missing, blank and "auto" in any case are the same request, and never reach the
    // recognizer as a language code.
    for requested in [None, Some(""), Some("  "), Some("auto"), Some(" AUTO ")] {
        // No LID: the first eligible language, at once.
        assert_eq!(
            stream_start_language(&pack, false, requested, None),
            Ok(Some("en".into()))
        );
        // LID and a choice to make: listen first.
        assert_eq!(
            stream_start_language(&pack, true, requested, None),
            Ok(None)
        );
        // Candidates narrow the pack, in the caller's order.
        let uk_ru = langs(&["uk", "fr", "ru"]);
        assert_eq!(
            stream_start_language(&pack, false, requested, Some(&uk_ru)),
            Ok(Some("uk".into()))
        );
        assert_eq!(
            stream_start_language(&pack, true, requested, Some(&uk_ru)),
            Ok(None)
        );
        // One language left: nothing to detect.
        let ru = langs(&["ru", "de"]);
        assert_eq!(
            stream_start_language(&pack, true, requested, Some(&ru)),
            Ok(Some("ru".into()))
        );
        // None left: an error, with or without LID, not the pack's first language.
        let disjoint = langs(&["fr", "de"]);
        for has_lid in [false, true] {
            assert_eq!(
                stream_start_language(&pack, has_lid, requested, Some(&disjoint)),
                Err("unsupported_language")
            );
        }
    }

    // An explicit language starts at once; candidates are only about "auto".
    let disjoint = langs(&["fr"]);
    assert_eq!(
        stream_start_language(&pack, true, Some(" uk "), Some(&disjoint)),
        Ok(Some("uk".into()))
    );
}

#[test]
fn auto_prefix_waits_for_speech_and_is_bounded() {
    use crate::asr::{AutoPrefix, STREAM_AUTO_MAX, STREAM_AUTO_SPEECH, STREAM_AUTO_STEP};

    // "Speech" is every non-zero sample; 1.5 s of silence, then talking.
    let speech = |x: &[f32]| x.iter().filter(|v| **v != 0.0).count();
    let onset = STREAM_AUTO_STEP * 3 / 2;
    let mut audio = vec![0.0f32; onset];
    audio.resize(STREAM_AUTO_MAX * 2, 0.5);
    let want = (onset + STREAM_AUTO_SPEECH).next_multiple_of(STREAM_AUTO_STEP);

    // The same stretch is heard however the host cuts its chunks, and buffered
    // memory never exceeds the decision point or `STREAM_AUTO_MAX`.
    for chunk in [160, 1_024, 16_000, 50_000, audio.len()] {
        let mut prefix = AutoPrefix::new();
        let mut fed = 0;
        let mut resolved = None;
        for c in audio.chunks(chunk) {
            if let Some((heard, consumed)) = prefix.push(c, speech) {
                resolved = Some((heard, fed + consumed));
                break;
            }
            fed += c.len();
            assert!(
                prefix.len() <= STREAM_AUTO_MAX,
                "chunk {chunk} exceeded max"
            );
        }
        let (heard, total_consumed) = resolved.expect("should settle");
        assert_eq!(heard, want, "chunk {chunk}");
        assert_eq!(total_consumed, want, "chunk {chunk} consumed exact prefix");
        assert_eq!(prefix.len(), want, "chunk {chunk} buffered exact prefix");
        assert!(
            prefix.len() <= STREAM_AUTO_MAX,
            "chunk {chunk} exceeded cap"
        );
    }

    // Silence is not waited on forever, and a single oversized silence chunk
    // still caps the held prefix at `STREAM_AUTO_MAX` samples.
    let mut prefix = AutoPrefix::new();
    let silence = vec![0.0f32; 1_600];
    let pushes = (1..).find(|_| prefix.push(&silence, speech).is_some());
    assert_eq!(pushes, Some(STREAM_AUTO_MAX / silence.len()));

    let mut huge_prefix = AutoPrefix::new();
    let huge_silence = vec![0.0f32; STREAM_AUTO_MAX * 3];
    let (heard, consumed) = huge_prefix
        .push(&huge_silence, speech)
        .expect("oversized silence must settle at STREAM_AUTO_MAX");
    assert_eq!(heard, STREAM_AUTO_MAX);
    assert_eq!(consumed, STREAM_AUTO_MAX);
    assert_eq!(huge_prefix.len(), STREAM_AUTO_MAX);
}

/// `"auto"` streams on a real multi-language pack. Runs where the `fr-de` pack is
/// cached; `TINYASR_TEST_DE_WAV` (German speech, 16 kHz mono PCM16) adds the
/// detection of a language that is not the pack's first.
#[test]
fn asr_stream_auto_end_to_end_when_local_multilingual_models_cached() {
    let cache = std::env::var("HOME")
        .map(|h| PathBuf::from(h).join(".cache/voicetypr-tinyasr-spike"))
        .unwrap_or_default();
    let [model, vad, lid] =
        ["fr-de.tzf", "silero_vad.onnx", "tinylid.bin"].map(|name| cache.join(name));
    if !model.exists() || !vad.exists() || !lid.exists() {
        return;
    }
    let open = |with_lid: bool| {
        let mut cfg = json!({
            "model_path": model.to_string_lossy(),
            "vad_path": vad.to_string_lossy(),
        });
        if with_lid {
            cfg["lid_path"] = json!(lid.to_string_lossy());
        }
        let cfg = cstr(&cfg);
        let mut handle: *mut VoicetyprAsrHandle = ptr::null_mut();
        let env = take_envelope(unsafe { voicetypr_asr_open(cfg.as_ptr(), &mut handle) });
        assert_eq!(env["ok"], true, "open failed: {env}");
        handle
    };
    let start = |handle, cfg: Value| {
        let mut stream: *mut VoicetyprAsrStreamHandle = ptr::null_mut();
        let cfg = cstr(&cfg);
        let env =
            take_envelope(unsafe { voicetypr_asr_stream_start(handle, cfg.as_ptr(), &mut stream) });
        (env, stream)
    };
    let feed = |stream, x: &[f32]| {
        let env = take_envelope(unsafe { voicetypr_asr_stream_feed(stream, x.as_ptr(), x.len()) });
        assert_eq!(env["ok"], true, "feed failed: {env}");
        env["data"].clone()
    };
    let finish = |stream| {
        let env = take_envelope(unsafe { voicetypr_asr_stream_finish(stream) });
        assert_eq!(env["ok"], true, "finish failed: {env}");
        unsafe { voicetypr_asr_stream_close(stream) };
        env["data"].clone()
    };

    // Without LID "auto" starts at once in the first eligible language.
    let handle = open(false);
    let (env, stream) = start(
        handle,
        json!({"language": "auto", "lid_candidates": ["de"]}),
    );
    assert_eq!(env["data"]["language"], "de", "{env}");
    assert_eq!(finish(stream)["language"], "de");
    unsafe { voicetypr_asr_close(handle) };

    let handle = open(true);
    let (env, stream) = start(
        handle,
        json!({"language": "auto", "lid_candidates": ["en", "ru"]}),
    );
    assert_eq!(env, json!({"ok": false, "error": "unsupported_language"}));
    assert!(stream.is_null());

    // Silence only: undecided until the limit, then the first language.
    let (env, stream) = start(handle, json!({}));
    assert_eq!(env["data"]["language"], "auto", "{env}");
    let silence = vec![0.0f32; 16_000];
    assert_eq!(feed(stream, &silence)["language"], Value::Null);
    for second in 2..=10 {
        let want = if second < 10 {
            Value::Null
        } else {
            json!("fr")
        };
        assert_eq!(feed(stream, &silence)["language"], want, "second {second}");
    }
    assert_eq!(finish(stream)["text"], "");

    if let Ok(path) = std::env::var("TINYASR_TEST_DE_WAV") {
        let bytes = std::fs::read(path).expect("read wav");
        let audio = decode_wav_bytes_16k_mono(&bytes).expect("wav").samples_16k;
        let run = |cfg: Value, audio: &[f32]| {
            let (env, stream) = start(handle, cfg);
            assert_eq!(env["ok"], true, "{env}");
            audio.chunks(1_600).for_each(|c| {
                feed(stream, c);
            });
            finish(stream)
        };
        let auto = run(json!({"language": "auto"}), &audio);
        let explicit = run(json!({"language": "de"}), &audio);
        assert_eq!(auto["language"], "de");
        assert!(!auto["text"].as_str().unwrap().is_empty());
        // Everything held back was replayed: the words of a stream that knew its language.
        assert_eq!(auto["text"], explicit["text"]);
        // A stream that ends while still undecided settles on what it has.
        let short = run(json!({"language": "auto"}), &audio[..24_000]);
        assert_eq!(short["language"], "de");
    }
    unsafe { voicetypr_asr_close(handle) };
}
