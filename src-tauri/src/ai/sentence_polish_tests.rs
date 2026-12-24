use super::*;

fn fingerprint_input<'a>(
    prompt: &'a str,
    reference: Option<&'a ContextReference>,
) -> ConfigFingerprintInput<'a> {
    ConfigFingerprintInput {
        provider: "openai",
        model: "model",
        reasoning_level: Some("low"),
        fast_mode: false,
        preset: EnhancementPreset::CleanDictation,
        output_language: None,
        transcript_language: Some("en"),
        spoken_punctuation: false,
        keep_words: false,
        prompt,
        indic: None,
        reference,
    }
}

fn fingerprint(prompt: &str, reference: Option<&ContextReference>) -> ConfigFingerprint {
    ConfigFingerprint::new(fingerprint_input(prompt, reference))
}

fn chunk(source: &str, polished: &str, fingerprint: ConfigFingerprint) -> CachedChunk {
    CachedChunk {
        source: source.to_string(),
        polished: polished.to_string(),
        fingerprint,
    }
}

fn active_tail() -> &'static str {
    "the final sentence is still being dictated and must stay outside the cache"
}

#[test]
fn extracts_furthest_closed_sentence_with_default_size_and_trailing_buffer() {
    let first = "This first carefully written sentence contains enough words for the speculative cache to consider it complete.";
    let second = "The second complete sentence also carries enough words and detail to become the furthest safe boundary.";
    let text = format!("{first} {second} {}", active_tail());
    let extracted = extract_closed_prefix(&text, 0, MIN_CHUNK_CHARS, MIN_TRAILING_CHARS)
        .expect("two closed sentences should extract");
    assert_eq!(extracted, format!("{first} {second}"));

    let covered = first.len() + 1;
    let extracted = extract_closed_prefix(&text, covered, MIN_CHUNK_CHARS, MIN_TRAILING_CHARS)
        .expect("the already-covered prefix must not be repeated");
    assert_eq!(extracted, second);
}

#[test]
fn refuses_active_sentence_and_too_small_chunks() {
    let first = "This complete sentence has enough words inside it to qualify.";
    for tail in ["short", "still active"] {
        let text = format!("{first} {tail}");
        assert_eq!(
            extract_closed_prefix(&text, 0, 20, MIN_TRAILING_CHARS),
            None,
            "tail {tail:?} must leave a twenty-character buffer"
        );
    }

    let tiny = "One small sentence. this trailing text is more than long enough";
    assert_eq!(extract_closed_prefix(tiny, 0, 80, 20), None);
    let few_words = "Supercalifragilisticexpialidocious antidisestablishmentarianism pneumonoultramicroscopicsilicovolcanoconiosis. this trailing text is long enough";
    assert_eq!(extract_closed_prefix(few_words, 0, 20, 20), None);
}

#[test]
fn does_not_split_numbers_versions_initialisms_ellipses_or_abbreviations() {
    let tail = "while the active sentence continues with enough trailing text";
    for (text, expected_end) in [
        (
            format!("Dr. Smith wrote the careful result with several additional words. {tail}"),
            "Dr. Smith wrote the careful result with several additional words.",
        ),
        (
            format!("We use e.g. small examples in this careful explanation for readers. {tail}"),
            "We use e.g. small examples in this careful explanation for readers.",
        ),
        (
            format!("The note says—Dr. Smith wrote the careful result with enough words. {tail}"),
            "The note says—Dr. Smith wrote the careful result with enough words.",
        ),
        (
            format!("The U.S. team finished the careful report with enough words. {tail}"),
            "The U.S. team finished the careful report with enough words.",
        ),
        (
            format!("Release v2.2.0 is ready for every careful tester in the group. {tail}"),
            "Release v2.2.0 is ready for every careful tester in the group.",
        ),
        (
            format!("The value 3.14 appears in this careful sentence with enough words. {tail}"),
            "The value 3.14 appears in this careful sentence with enough words.",
        ),
        (
            format!("Wait... then we continued the careful sentence with enough words. {tail}"),
            "Wait... then we continued the careful sentence with enough words.",
        ),
    ] {
        let extracted = extract_closed_prefix(&text, 0, 20, 20).expect(text.as_str());
        assert_eq!(extracted, expected_end);
    }

    for text in [
        format!("We packed pens, paper, etc. {tail}"),
        format!("This sentence ends with 1. {tail}"),
        format!("Mr. {tail}"),
    ] {
        assert_eq!(extract_closed_prefix(&text, 0, 5, 20), None, "{text}");
    }
}

#[test]
fn handles_indic_cjk_emoji_and_smart_quotes_on_char_boundaries() {
    let hindi_first = "यह एक लंबा वाक्य है जिसमें परीक्षण के लिए पर्याप्त शब्द और विस्तार है।";
    let hindi_second = "दूसरा वाक्य भी पूरा है और इसमें भी पर्याप्त शब्द हैं।";
    let hindi_tail = "और अंतिम वाक्य अभी बोला जा रहा है";
    let hindi = format!("{hindi_first} {hindi_second} {hindi_tail}");
    assert_eq!(
        extract_closed_prefix(&hindi, 0, 20, 20),
        Some(format!("{hindi_first} {hindi_second}").as_str())
    );

    let cjk_first = "今天下午我们一起去公园散步聊天。";
    let cjk_second = "明天早上我们继续讨论计划。";
    let cjk_tail = "最后一句正在输入里面";
    let cjk = format!("{cjk_first} {cjk_second} {cjk_tail}");
    assert_eq!(
        extract_closed_prefix(&cjk, 0, 5, 5),
        Some(format!("{cjk_first} {cjk_second}").as_str())
    );

    let quoted = format!(
        "The emoji 🦀✨ sentence has enough careful words for a safe boundary.”) {}",
        active_tail()
    );
    let extracted = extract_closed_prefix(&quoted, 0, 20, 20).unwrap();
    let mut closing = extracted.chars().rev();
    assert_eq!(closing.next(), Some(')'));
    assert_eq!(closing.next(), Some('”'));
    assert_eq!(closing.next(), Some('.'));

    let emoji = "🦀🦀🦀 carefully spoken words make this sentence complete enough. tail text is long enough";
    assert_eq!(extract_closed_prefix(emoji, 1, 5, 5), None);
}

#[test]
fn caps_chunks_and_still_uses_the_furthest_in_bounds_boundary() {
    let first = format!("{}.", "word ".repeat(20).trim_end());
    let oversized = format!("{}.", "word ".repeat(340).trim_end());
    let text = format!("{first} {oversized} {}", active_tail());
    assert_eq!(
        extract_closed_prefix(&text, 0, 5, 20),
        Some(first.as_str()),
        "the second boundary exceeds MAX_CHUNK_CHARS, so the first remains the hit"
    );
}

#[test]
fn back_reference_cues_match_whole_words_only() {
    for tail in [
        "Actually, Tuesday works better",
        "please scratch that completely",
        "WAIT NO use Friday",
        "never mind the earlier date",
        "Nevermind. Use Friday",
        "cancel that appointment",
        "please forget that version",
        "change that appointment",
        "make that Friday instead",
        "I mean the other one",
        "no wait, Tuesday",
        "use the second instead",
        "correction: Friday",
    ] {
        assert!(has_back_reference_cue(tail), "{tail}");
    }
    for tail in [
        "factual information only",
        "the actuality of it",
        "neverminded is not a cue",
        "insteading is not a word",
        "make thatch for the roof",
        "a correctional facility",
    ] {
        assert!(!has_back_reference_cue(tail), "{tail}");
    }
}

#[test]
fn fingerprint_changes_with_configuration_and_redacts_inputs() {
    let reference = ContextReference::bounded("PRIVATE_BEFORE", "", false);
    let base = fingerprint("prompt", Some(&reference));
    assert_eq!(base, fingerprint("prompt", Some(&reference)));
    assert_ne!(base, fingerprint("changed prompt", Some(&reference)));
    assert_ne!(base, fingerprint("prompt", None));
    for input in [
        ConfigFingerprintInput {
            provider: "custom",
            ..fingerprint_input("prompt", Some(&reference))
        },
        ConfigFingerprintInput {
            model: "other-model",
            ..fingerprint_input("prompt", Some(&reference))
        },
        ConfigFingerprintInput {
            reasoning_level: None,
            ..fingerprint_input("prompt", Some(&reference))
        },
        ConfigFingerprintInput {
            fast_mode: true,
            ..fingerprint_input("prompt", Some(&reference))
        },
        ConfigFingerprintInput {
            preset: EnhancementPreset::Writing,
            ..fingerprint_input("prompt", Some(&reference))
        },
        ConfigFingerprintInput {
            output_language: Some("fr"),
            ..fingerprint_input("prompt", Some(&reference))
        },
        ConfigFingerprintInput {
            transcript_language: Some("es"),
            ..fingerprint_input("prompt", Some(&reference))
        },
        ConfigFingerprintInput {
            spoken_punctuation: true,
            ..fingerprint_input("prompt", Some(&reference))
        },
        ConfigFingerprintInput {
            keep_words: true,
            ..fingerprint_input("prompt", Some(&reference))
        },
    ] {
        assert_ne!(base, ConfigFingerprint::new(input));
    }
    let selected = ContextReference::bounded("PRIVATE_BEFORE", "PRIVATE_SELECTION", false);
    assert_ne!(base, fingerprint("prompt", Some(&selected)));
    assert!(!format!("{base:?}").contains("PRIVATE_BEFORE"));

    let without_reference_instruction = fingerprint("system prompt", None);
    let with_reference_instruction = fingerprint(
        &format!(
            "system prompt{}",
            crate::ai::context_reference::CONTEXT_REFERENCE_INSTRUCTIONS
        ),
        None,
    );
    assert_eq!(without_reference_instruction, with_reference_instruction);

    let indic = transcript_text::scripts::IndicPolishIntent {
        language: transcript_text::scripts::IndicLanguage::Hi,
        target: None,
        keep_latin: true,
        terms: vec!["private term".into()],
    };
    let with_indic = ConfigFingerprint::new(ConfigFingerprintInput {
        indic: Some(&indic),
        ..ConfigFingerprintInput {
            provider: "openai",
            model: "model",
            reasoning_level: Some("low"),
            fast_mode: false,
            preset: EnhancementPreset::CleanDictation,
            output_language: None,
            transcript_language: Some("hi"),
            spoken_punctuation: false,
            keep_words: false,
            prompt: "prompt",
            indic: None,
            reference: None,
        }
    });
    assert_ne!(with_indic, fingerprint("prompt", None));
}

#[test]
fn matches_multi_chunk_prefix_and_preserves_paragraph_separators() {
    let fp = fingerprint("prompt", None);
    let chunks = vec![
        chunk("First raw sentence.", "First polished sentence.", fp),
        chunk("Second raw sentence.", "Second polished sentence.", fp),
    ];
    let input = "First raw sentence.\n\nSecond raw sentence. Tail sentence is active";
    let matched = match_cached_prefix(input, &chunks, &fp).unwrap();
    assert_eq!(
        matched.polished_prefix,
        "First polished sentence.\n\nSecond polished sentence."
    );
    assert_eq!(matched.tail, "Tail sentence is active");
    assert_eq!(matched.separator_before_tail, " ");
    assert_eq!(matched.chunks_hit, 2);
    assert_eq!(
        matched.cached_source_chars,
        "First raw sentence.".chars().count() + "Second raw sentence.".chars().count()
    );

    let spaced = "First raw sentence. Second raw sentence.\n\nTail sentence is active";
    let matched = match_cached_prefix(spaced, &chunks, &fp).unwrap();
    assert_eq!(
        matched.polished_prefix,
        "First polished sentence. Second polished sentence."
    );
    assert_eq!(matched.separator_before_tail, "\n\n");
}

#[test]
fn prefix_matcher_uses_consecutive_hits_and_rejects_unsafe_tails() {
    let fp = fingerprint("prompt", None);
    let chunks = vec![
        chunk("First raw sentence.", "First polished sentence.", fp),
        chunk("Second raw sentence.", "Second polished sentence.", fp),
    ];

    let later_mismatch = "First raw sentence. A changed second sentence. Tail remains";
    let matched = match_cached_prefix(later_mismatch, &chunks, &fp).unwrap();
    assert_eq!(matched.polished_prefix, "First polished sentence.");
    assert_eq!(matched.tail, "A changed second sentence. Tail remains");
    assert_eq!(matched.chunks_hit, 1);

    for input in [
        "First raw sentenceX. A changed second sentence.",
        "Zero raw sentence. First raw sentence.",
    ] {
        assert!(
            match_cached_prefix(input, &chunks, &fp).is_none(),
            "{input}"
        );
    }

    let correction = "First raw sentence. Actually, use a different opening";
    assert!(match_cached_prefix(correction, &chunks, &fp).is_none());

    let wrong_fp = fingerprint("different", None);
    assert!(match_cached_prefix("First raw sentence. Tail", &chunks, &wrong_fp).is_none());
}

#[test]
fn cache_miss_classification_distinguishes_guard_branches() {
    let fp = fingerprint("prompt", None);
    let chunks = vec![
        chunk("First raw sentence.", "First polished sentence.", fp),
        chunk("Second raw sentence.", "Second polished sentence.", fp),
    ];

    assert!(matches!(
        classify_cached_prefix("First raw sentence. Tail", &[], &fp),
        CacheLookupOutcome::Miss(CacheMissReason::EmptyCache)
    ));

    let wrong_fp = fingerprint("different", None);
    assert!(matches!(
        classify_cached_prefix("First raw sentence. Tail", &chunks, &wrong_fp),
        CacheLookupOutcome::Miss(CacheMissReason::FingerprintMismatch)
    ));

    for input in [
        "First raw sentenceX. Tail",
        "Zero raw sentence. First raw sentence.",
    ] {
        assert!(matches!(
            classify_cached_prefix(input, &chunks, &fp),
            CacheLookupOutcome::Miss(CacheMissReason::PrefixMismatch)
        ));
    }

    let correction = "First raw sentence. Actually, use a different opening";
    assert!(matches!(
        classify_cached_prefix(correction, &chunks, &fp),
        CacheLookupOutcome::Miss(CacheMissReason::BackrefBailout)
    ));

    assert_eq!(CacheMissReason::NoSession.as_str(), "no_session");
    assert_eq!(CacheMissReason::Ineligible.as_str(), "ineligible");
    assert_eq!(CacheMissReason::EmptyCache.as_str(), "empty_cache");
    assert_eq!(
        CacheMissReason::FingerprintMismatch.as_str(),
        "fingerprint_mismatch"
    );
    assert_eq!(CacheMissReason::PrefixMismatch.as_str(), "prefix_mismatch");
    assert_eq!(CacheMissReason::BackrefBailout.as_str(), "backref_bailout");
}

#[test]
#[serial_test::serial]
fn take_cached_prefix_outcome_distinguishes_ineligible_no_session_and_empty_cache() {
    let fp = fingerprint("prompt", None);
    assert!(matches!(
        take_cached_prefix_outcome(
            0,
            "First raw sentence. Tail",
            &fp,
            "openai",
            EnhancementPreset::CleanDictation,
            false,
            None,
            None,
        ),
        CacheLookupOutcome::Miss(CacheMissReason::Ineligible)
    ));
    assert!(matches!(
        take_cached_prefix_outcome(
            987_654_321,
            "First raw sentence. Tail",
            &fp,
            "openai",
            EnhancementPreset::CleanDictation,
            false,
            None,
            None,
        ),
        CacheLookupOutcome::Miss(CacheMissReason::NoSession)
    ));

    let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let generation = crate::commands::audio::begin_recording_generation();
    assert!(matches!(
        take_cached_prefix_outcome(
            generation,
            "First raw sentence. Tail",
            &fp,
            "openai",
            EnhancementPreset::CleanDictation,
            false,
            None,
            None,
        ),
        CacheLookupOutcome::Miss(CacheMissReason::EmptyCache)
    ));
    crate::commands::ai_lifecycle::cancel_take(generation);
}

#[test]
fn empty_tail_hit_and_word_boundary_rules_are_exact() {
    let fp = fingerprint("prompt", None);
    let chunks = vec![chunk("First raw sentence.", "First polished sentence.", fp)];
    let matched = match_cached_prefix("First raw sentence.", &chunks, &fp).unwrap();
    assert_eq!(matched.tail, "");
    assert_eq!(matched.separator_before_tail, "");
    assert_eq!(matched.chunks_hit, 1);
    let result = matched
        .empty_tail_result("provider".into(), "model".into())
        .unwrap();
    assert_eq!(result.output_text, "First polished sentence.");
    assert_eq!(result.duration_ms, 0);
    assert!(!result.fast_mode_fallback);

    let word_chunks = vec![chunk("hello", "polished hello", fp)];
    assert!(match_cached_prefix("helloworld", &word_chunks, &fp).is_none());
    assert!(match_cached_prefix("hello-world", &word_chunks, &fp).is_some());
}

#[test]
fn cache_claim_bounds_in_flight_chunks_and_errors() {
    let fp = fingerprint("prompt", None);
    let mut cache = TakeSentenceCache::default();
    assert!(!cache.attempted);
    assert!(cache.claim());
    assert!(cache.attempted);
    assert!(!cache.claim());
    cache.finish_in_flight();
    assert!(cache.claim());
    cache.finish_in_flight();

    for index in 0..MAX_CHUNKS_PER_TAKE {
        cache.chunks.push(chunk(
            &format!("Sentence {index}."),
            &format!("Polished {index}."),
            fp,
        ));
    }
    assert!(!cache.claim(), "chunk cap must close the lane");

    let mut cache = TakeSentenceCache::default();
    cache.disable();
    assert!(!cache.claim(), "an error disables speculation for the take");
}

#[test]
#[serial_test::serial]
fn prefetch_stop_cancellation_does_not_cancel_main_take_token() {
    let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let generation = crate::commands::audio::begin_recording_generation();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let token = crate::commands::ai_lifecycle::recording_polish(generation, async {
                crate::commands::ai_lifecycle::polish_cancellation()
            })
            .await;
            assert!(!token.is_cancelled());
        });
    crate::commands::ai_lifecycle::cancel_take(generation);
}

#[test]
#[serial_test::serial]
fn in_flight_guard_releases_the_speculative_claim_on_drop() {
    let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let generation = crate::commands::audio::begin_recording_generation();
    assert!(
        crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
            lifecycle.sentence_cache.claim()
        })
        .expect("test lifecycle")
    );
    {
        let _guard = super::worker::InFlightGuard::new(generation);
    }
    assert!(
        crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
            !lifecycle.sentence_cache.in_flight
        })
        .expect("test lifecycle")
    );
    crate::commands::ai_lifecycle::cancel_take(generation);
}

#[test]
#[serial_test::serial]
fn speculative_outcomes_update_chunks_coverage_and_error_disablement() {
    let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let generation = crate::commands::audio::begin_recording_generation();
    let fp = fingerprint("prompt", None);
    super::worker::record_speculative_outcome(
        generation,
        super::worker::SpeculativeOutcome::Completed {
            chunk: chunk("Raw sentence.", "Polished sentence.", fp),
            covered_bytes: 42,
            epoch: 0,
        },
    );
    crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
        assert_eq!(lifecycle.sentence_cache.chunks.len(), 1);
        assert_eq!(lifecycle.sentence_cache.covered_bytes, 42);
    })
    .expect("test lifecycle");

    super::worker::record_speculative_outcome(
        generation,
        super::worker::SpeculativeOutcome::Disabled,
    );
    assert!(
        crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
            !lifecycle.sentence_cache.claim()
        })
        .expect("test lifecycle")
    );
    crate::commands::ai_lifecycle::cancel_take(generation);
}

#[test]
#[serial_test::serial]
fn take_cached_prefix_consumes_only_completed_cached_chunks_once() {
    let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let generation = crate::commands::audio::begin_recording_generation();
    let fp = fingerprint("prompt", None);
    crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
        lifecycle.sentence_cache.chunks.push(chunk(
            "First raw sentence.",
            "First polished sentence.",
            fp,
        ));
        lifecycle.sentence_cache.in_flight = true;
    })
    .expect("test lifecycle");

    let matched = take_cached_prefix(
        generation,
        "First raw sentence. Tail remains active",
        &fp,
        "openai",
        EnhancementPreset::CleanDictation,
        false,
        None,
        None,
    )
    .expect("completed chunk should match even though another request is in flight");
    assert_eq!(matched.tail, "Tail remains active");
    assert!(take_cached_prefix(
        generation,
        "First raw sentence. Tail remains active",
        &fp,
        "openai",
        EnhancementPreset::CleanDictation,
        false,
        None,
        None,
    )
    .is_none());
    crate::commands::ai_lifecycle::cancel_take(generation);
}

#[test]
fn stop_cache_eligibility_is_fail_closed() {
    let reference = ContextReference::bounded("before", "selected", false);
    for (generation, preset, transform, provider, reference) in [
        (0, EnhancementPreset::CleanDictation, false, "openai", None),
        (9, EnhancementPreset::Writing, false, "openai", None),
        (9, EnhancementPreset::CleanDictation, true, "openai", None),
        (
            9,
            EnhancementPreset::CleanDictation,
            false,
            "claude-code",
            None,
        ),
        (
            9,
            EnhancementPreset::CleanDictation,
            false,
            "openai",
            Some(&reference),
        ),
    ] {
        assert!(!stop_cache_eligible(
            generation, provider, preset, transform, None, reference,
        ));
    }
}
