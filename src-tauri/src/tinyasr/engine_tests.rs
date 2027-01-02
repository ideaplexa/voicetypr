use super::*;
use crate::writing::CustomWord;

fn cands(codes: &[&str]) -> Vec<String> {
    codes.iter().map(|code| (*code).to_owned()).collect()
}

fn test_writes_english(code: &str) -> bool {
    matches!(code, "bn" | "hi")
}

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
fn relative_share_lock_and_writes_english_tie_break() {
    assert_eq!(std::hint::black_box(DEFAULT_CONTEXT_SCORE), 1.8);
    assert_eq!(std::hint::black_box(splitter::LOCK_SHARE), 0.95);

    // 95% relative share locks even when another language was used last.
    let en_bn = cands(&["en", "bn"]);
    assert_eq!(
        locked_candidate(&en_bn, Some(("en".into(), 0.95))),
        Some("en".into())
    );
    assert_eq!(locked_candidate(&en_bn, Some(("en".into(), 0.94))), None);
    assert_eq!(
        select_auto_language(
            &en_bn,
            Some("bn"),
            Some(("en".into(), 0.95)),
            &[("en", 0.95), ("bn", 0.05)],
            &test_writes_english
        ),
        "en"
    );

    // Uncertain English leans to a pack that can also write English.
    assert_eq!(
        select_auto_language(
            &en_bn,
            None,
            Some(("en".into(), 0.88)),
            &[("en", 0.88), ("bn", 0.12)],
            &test_writes_english
        ),
        "bn"
    );
    assert_eq!(
        select_auto_language(
            &en_bn,
            Some("en"),
            Some(("en".into(), 0.88)),
            &[("en", 0.88), ("bn", 0.12)],
            &test_writes_english
        ),
        "bn"
    );
    let en_hi = cands(&["en", "hi"]);
    assert_eq!(
        select_auto_language(
            &en_hi,
            None,
            Some(("en".into(), 0.88)),
            &[("en", 0.88), ("hi", 0.12)],
            &test_writes_english
        ),
        "hi"
    );
    // A weak hint below the fallback floor keeps English.
    assert_eq!(
        select_auto_language(
            &en_bn,
            None,
            Some(("en".into(), 0.92)),
            &[("en", 0.92), ("bn", 0.08)],
            &test_writes_english
        ),
        "en"
    );

    // German and Arabic packs do not write English: uncertain stays English
    // (or the previous language).
    for other in ["de", "ar"] {
        let candidates = cands(&["en", other]);
        assert_eq!(
            select_auto_language(
                &candidates,
                None,
                Some(("en".into(), 0.88)),
                &[("en", 0.88), (other, 0.12)],
                &test_writes_english
            ),
            "en",
            "{other}"
        );
        assert_eq!(
            select_auto_language(
                &candidates,
                Some(other),
                Some(("en".into(), 0.88)),
                &[("en", 0.88), (other, 0.12)],
                &test_writes_english
            ),
            other,
            "{other}"
        );
    }

    // Low-confidence English with only `en-ru-uk` or `en-es-it-pt` installed
    // keeps English (never misrouting to Russian or Spanish).
    assert_eq!(
        select_auto_language(
            &cands(&["en", "ru", "uk"]),
            None,
            Some(("en".into(), 0.54)),
            &[("en", 0.54), ("ru", 0.25)],
            &test_writes_english
        ),
        "en"
    );
    assert_eq!(
        select_auto_language(
            &cands(&["en", "es", "it", "pt"]),
            None,
            Some(("en".into(), 0.54)),
            &[("en", 0.54), ("es", 0.22)],
            &test_writes_english
        ),
        "en"
    );
    // Low-confidence Banglish (en 0.36 with bn heard) routes to Bangla.
    assert_eq!(
        select_auto_language(
            &en_bn,
            None,
            Some(("en".into(), 0.36)),
            &[("en", 0.36), ("bn", 0.34)],
            &test_writes_english
        ),
        "bn"
    );
    assert_eq!(
        select_auto_language(
            &cands(&["en", "ru", "uk", "bn"]),
            Some("bn"),
            Some(("en".into(), 0.36)),
            &[("en", 0.36), ("other", 0.40)],
            &test_writes_english
        ),
        "bn"
    );
}

#[test]
fn declared_languages_restrict_candidates_and_keep_uninstalled_ones() {
    // en-ru-uk is installed, but the user declared only en and bn: ru/uk never
    // become LID candidates.
    assert_eq!(
        auto_candidates(
            &["en", "ru", "uk", "bn"],
            &["en".to_owned(), "bn".to_owned()]
        ),
        ["en", "bn"]
    );
    // A ticked language with no installed pack stays a candidate.
    assert_eq!(
        auto_candidates(&["en", "bn"], &["en".to_owned(), "hi".to_owned()]),
        ["en", "hi"]
    );
    // Without declared languages, installed packs decide.
    assert_eq!(
        auto_candidates(&["en", "ru", "uk"], &[]),
        ["en", "ru", "uk"]
    );
    // "auto" is never a candidate.
    assert_eq!(
        auto_candidates(&["en"], &["auto".to_owned(), "bn".to_owned()]),
        ["bn"]
    );
    assert_eq!(auto_candidates(&["en"], &["auto".to_owned()]), ["en"]);
}

#[test]
fn lru_cache_keeps_two_packs_and_evicts_the_least_recently_used() {
    let mut lru = Lru::new(2);
    assert_eq!(lru.insert("a", 1u32), None);
    assert_eq!(lru.insert("b", 2), None);
    assert_eq!(lru.len(), 2);
    // Touching a makes b the least recently used.
    assert_eq!(lru.touch(&"a"), Some(&1));
    assert_eq!(lru.insert("c", 3), Some(("b", 2)));
    assert_eq!(lru.len(), 2);
    assert_eq!(lru.touch(&"b"), None);
    assert_eq!(lru.touch(&"a"), Some(&1));
    assert_eq!(lru.touch(&"c"), Some(&3));
    // Re-inserting an existing pack replaces it without eviction.
    assert_eq!(lru.insert("a", 10), None);
    assert_eq!(lru.touch(&"a"), Some(&10));
    assert_eq!(lru.len(), 2);
}

#[test]
fn memory_pressure_drops_two_packs_to_one_then_none() {
    let mut lru = Lru::new(2);
    lru.insert("a", 1u32);
    lru.insert("b", 2);
    assert_eq!(lru.retain_recent(1), 1);
    assert_eq!(lru.len(), 1);
    // The most recently used pack survives.
    assert_eq!(lru.touch(&"a"), None);
    assert_eq!(lru.touch(&"b"), Some(&2));
    assert_eq!(lru.retain_recent(0), 1);
    assert!(lru.is_empty());
    // A pressure pass never keeps more than the capacity.
    let mut lru = Lru::new(2);
    lru.insert("a", 1u32);
    assert_eq!(lru.retain_recent(2), 0);
    assert_eq!(lru.len(), 1);
    // The engine exposes the same drop path; nothing loaded drops nothing.
    let mut engine = TinyAsrEngine::default();
    assert_eq!(engine.evict_packs(1), 0);
    assert_eq!(engine.evict_packs(0), 0);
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
            &[],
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
            &[],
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
        engine.detector(dir.path(), &[]).err(),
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
            &[],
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
            &[],
            &Default::default(),
            &CancellationToken::new()
        ),
        Err("Transcription cancelled")
    );
    assert!(engine.resident.is_empty() && engine.lid.is_none() && engine.vad.is_none());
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
            .decode(
                temp.path(),
                &samples,
                code,
                &[],
                &Default::default(),
                &cancel,
            )
            .unwrap();
        if code != "bn" {
            assert_eq!(language, "en");
            assert!(text.to_lowercase().contains("speech"));
        }
    }
    assert!(engine.lid.is_some());
    assert!(!engine.resident.is_empty());
    assert_eq!(engine.resident.entries.last().unwrap().0, "en-es-it-pt");
    engine.unload();
    assert!(engine.resident.is_empty() && engine.lid.is_none() && engine.vad.is_none());
}
