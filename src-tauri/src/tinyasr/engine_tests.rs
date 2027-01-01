use super::*;
use crate::writing::CustomWord;
#[test]
fn dictionary_context_phrases_respect_language_and_enabled() {
    let word = |name: &str, enabled: bool, language: &str| CustomWord {
        phrase: name.into(),
        enabled,
        language: Some(language.into()),
        ..Default::default()
    };
    let settings = WritingSettings {
        custom_words: vec![
            word("Voicetypr", true, "en"),
            word("Other", true, "fr"),
            word("Hidden", false, "en"),
        ],
        ..Default::default()
    };
    assert_eq!(context_phrases(&settings, "en"), ["Voicetypr"]);
}
#[test]
fn context_score_default_and_banglish_lid_confidence_guard() {
    assert_eq!(std::hint::black_box(DEFAULT_CONTEXT_SCORE), 1.8);
    assert_eq!(std::hint::black_box(MIN_AUTO_LID_PROB), 0.55);

    let cands = ["en", "ru", "uk", "bn"];
    // High-confidence detection (>= 0.55) routes directly to detected language.
    assert_eq!(
        select_auto_language(
            &cands,
            Some("bn"),
            Some(("en".into(), 0.91)),
            &[("en", 0.91)]
        ),
        "en"
    );
    assert_eq!(
        select_auto_language(
            &cands,
            Some("en"),
            Some(("bn".into(), 0.55)),
            &[("bn", 0.55)]
        ),
        "bn"
    );
    // Low-confidence English with ONLY `en-ru-uk` or `en-es-it-pt` installed MUST retain `"en"`
    // (never misrouting cold-start English @ 0.54 to Russian or Spanish!).
    assert_eq!(
        select_auto_language(
            &["en", "ru", "uk"],
            None,
            Some(("en".into(), 0.54)),
            &[("en", 0.54), ("ru", 0.25)]
        ),
        "en"
    );
    assert_eq!(
        select_auto_language(
            &["en", "es", "it", "pt"],
            None,
            Some(("en".into(), 0.54)),
            &[("en", 0.54), ("es", 0.22)]
        ),
        "en"
    );
    // Even with `bn` installed, low-confidence English without Bengali in top-3 retains `"en"`.
    assert_eq!(
        select_auto_language(
            &["bn", "en"],
            None,
            Some(("en".into(), 0.54)),
            &[("en", 0.54), ("other", 0.44)]
        ),
        "en"
    );
    // Low-confidence Banglish code-switching (`("en", 0.3586)` with `"bn"` in top-3 @ 0.34) routes to `"bn"`,
    // and an active prior `"bn"` take also stays `"bn"` on low-confidence input.
    assert_eq!(
        select_auto_language(
            &cands,
            Some("bn"),
            Some(("en".into(), 0.3586)),
            &[("en", 0.3586), ("other", 0.40)]
        ),
        "bn"
    );
    assert_eq!(
        select_auto_language(
            &["en", "bn"],
            None,
            Some(("en".into(), 0.3586)),
            &[("en", 0.3586), ("bn", 0.34)]
        ),
        "bn"
    );
}
#[test]
fn cancelled_or_failed_decode_never_overwrites_last_language() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = TinyAsrEngine {
        last_language: Some("bn".into()),
        ..Default::default()
    };
    // Failed take (missing pack for requested "en") must not overwrite `last_language`.
    assert!(engine
        .decode(
            dir.path(),
            &[0.1; 16000],
            "en",
            &Default::default(),
            &CancellationToken::new()
        )
        .is_err());
    assert_eq!(engine.last_language.as_deref(), Some("bn"));

    // Cancelled take must not overwrite `last_language`.
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(
        engine.decode(
            dir.path(),
            &[0.1; 16000],
            "en",
            &Default::default(),
            &cancelled
        ),
        Err("Transcription cancelled")
    );
    assert_eq!(engine.last_language.as_deref(), Some("bn"));

    // Late cancellation occurring DURING final `finish()`/`flatten()` (after all chunks passed the
    // loop check and even after non-empty words were produced) must still return Err and leave
    // `last_language` untouched.
    let late_cancel = CancellationToken::new();
    let res = collect_and_commit(
        &mut engine.last_language,
        engine.closed,
        "en".into(),
        &[0.1; 20_000],
        &late_cancel,
        |chunk, append| match chunk {
            Some(_) => append(tinyasr::Word {
                text: "Hello".into(),
                start: 0.0,
                end: 0.4,
                join: false,
            }),
            None => {
                append(tinyasr::Word {
                    text: "world.".into(),
                    start: 0.4,
                    end: 0.8,
                    join: false,
                });
                late_cancel.cancel();
            }
        },
    );
    assert_eq!(res, Err("Transcription cancelled"));
    assert_eq!(engine.last_language.as_deref(), Some("bn"));

    // Non-cancelled empty output also preserves prior `last_language`, whereas non-cancelled
    // non-empty output commits the new `last_language`.
    assert_eq!(
        collect_and_commit(
            &mut engine.last_language,
            engine.closed,
            "en".into(),
            &[0.0; 8_000],
            &CancellationToken::new(),
            |_, _| {},
        ),
        Ok((String::new(), "en".into()))
    );
    assert_eq!(engine.last_language.as_deref(), Some("bn"));

    assert_eq!(
        collect_and_commit(
            &mut engine.last_language,
            engine.closed,
            "en".into(),
            &[0.1; 8_000],
            &CancellationToken::new(),
            |chunk, append| {
                if chunk.is_none() {
                    append(tinyasr::Word {
                        text: "Hello.".into(),
                        start: 0.0,
                        end: 0.5,
                        join: false,
                    });
                }
            },
        ),
        Ok(("Hello.".into(), "en".into()))
    );
    assert_eq!(engine.last_language.as_deref(), Some("en"));
}
#[test]
fn unloading_ends_live_sessions_but_not_the_ones_after_it() {
    let mut engine = TinyAsrEngine::default();
    let before = engine.revoked.clone();
    engine.unload();
    assert!(before.load(Ordering::SeqCst));
    assert!(!engine.revoked.load(Ordering::SeqCst));
    engine.shutdown();
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        engine.load(dir.path(), "en").err(),
        Some("Transcription cancelled")
    );
    assert_eq!(
        engine.detector(dir.path()).err(),
        Some("Transcription cancelled")
    );
}
#[test]
fn remember_language_ignores_unloaded_and_superseded_takes() {
    let mut engine = TinyAsrEngine::default();
    let live_token = engine.revoked.clone();
    engine.remember_language("bn".into(), &live_token, 5);
    assert_eq!(engine.last_language.as_deref(), Some("bn"));
    // Newer batch decode advances generation; an older live completion cannot overwrite it.
    engine.note_decode_generation(Some(6));
    engine.last_language = Some("en".into());
    engine.remember_language("bn".into(), &live_token, 5);
    assert_eq!(engine.last_language.as_deref(), Some("en"));
    // Unload trips the old token and rotates it; stale token cannot repopulate last_language.
    engine.unload();
    assert_eq!(engine.last_language, None);
    engine.remember_language("bn".into(), &live_token, 7);
    assert_eq!(engine.last_language, None);
}
#[test]
fn missing_pack_never_populates_cache() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = TinyAsrEngine::default();
    assert!(engine
        .decode(
            dir.path(),
            &[0.0; 16000],
            "bn",
            &Default::default(),
            &CancellationToken::new()
        )
        .is_err());
    engine.shutdown();
    assert_eq!(
        engine.decode(
            dir.path(),
            &[],
            "bn",
            &Default::default(),
            &CancellationToken::new()
        ),
        Err("Transcription cancelled")
    );
    assert!(engine.resident.is_none() && engine.lid.is_none());
}
/// Run with TINYASR_FIXTURES pointing at the pinned compressed bn, en-es-it-pt,
/// VAD and LID files plus a 16 kHz mono English speech sample.wav.
#[test]
#[ignore = "requires local model files and speech fixture"]
fn real_pack_lifecycle() {
    let source = std::path::PathBuf::from(std::env::var_os("TINYASR_FIXTURES").unwrap());
    let temp = tempfile::tempdir().unwrap();
    for a in [
        &CATALOG.shared.silero_vad,
        &CATALOG.shared.tinylid,
        super::super::catalog::pack("bn").unwrap(),
        super::super::catalog::pack("en-es-it-pt").unwrap(),
    ] {
        manager::publish(
            temp.path(),
            a,
            &std::fs::read(source.join(&a.file)).unwrap(),
        )
        .unwrap();
    }
    let samples: Vec<_> = hound::WavReader::open(source.join("sample.wav"))
        .unwrap()
        .into_samples::<i16>()
        .map(|x| x.unwrap() as f32 / 32768.)
        .collect();
    let mut engine = TinyAsrEngine::default();
    let cancel = CancellationToken::new();
    for code in ["bn", "en", "auto"] {
        let (text, language) = engine
            .decode(temp.path(), &samples, code, &Default::default(), &cancel)
            .unwrap();
        if code != "bn" {
            assert_eq!(language, "en");
            assert!(text.to_lowercase().contains("speech"));
        }
    }
    assert!(engine.lid.is_some());
    assert_eq!(engine.resident.as_ref().unwrap().0, "en-es-it-pt");
    engine.unload();
    assert!(engine.resident.is_none() && engine.lid.is_none());
}
