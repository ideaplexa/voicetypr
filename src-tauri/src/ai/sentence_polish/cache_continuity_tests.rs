use super::super::worker::{record_speculative_outcome, SpeculativeOutcome};
use super::super::{
    has_back_reference_cue, CachedChunk, ConfigFingerprint, ConfigFingerprintInput,
    TakeSentenceCache,
};
use crate::ai::prompts::EnhancementPreset;

const FIRST: &str = "First raw sentence.";
const SECOND: &str = "Second raw sentence.";

fn chunk(source: &str) -> CachedChunk {
    CachedChunk {
        source: source.to_string(),
        polished: "Polished.".to_string(),
        fingerprint: ConfigFingerprint::new(ConfigFingerprintInput {
            provider: "openai",
            model: "model",
            reasoning_level: None,
            fast_mode: false,
            preset: EnhancementPreset::CleanDictation,
            output_language: None,
            transcript_language: Some("en"),
            spoken_punctuation: false,
            keep_words: false,
            prompt: "prompt",
            indic: None,
            reference: None,
        }),
    }
}

fn cache_of(sources: &[&str]) -> TakeSentenceCache {
    TakeSentenceCache {
        chunks: sources.iter().map(|source| chunk(source)).collect(),
        covered_bytes: sources.iter().map(|source| source.len() + 1).sum(),
        ..Default::default()
    }
}

fn assert_invalidated(cache: &mut TakeSentenceCache) {
    assert!(cache.chunks.is_empty());
    assert_eq!(cache.covered_bytes, 0);
    assert_eq!(cache.epoch, 1);
    assert!(!cache.claim(), "speculation stays off for the take");
}

#[test]
fn late_command_deleting_a_cached_sentence_invalidates_the_cache() {
    let mut cache = cache_of(&[FIRST, SECOND]);
    let edited = transcript_text::apply_inline_edits(&format!(
        "{FIRST} {SECOND} delete last sentence and here is a much longer replacement ending."
    ))
    .text;
    assert!(edited.len() > cache.covered_bytes);
    assert!(!cache.retain_if_continuous(&edited));
    assert_invalidated(&mut cache);
}

#[test]
fn same_length_or_glued_prefix_replacement_invalidates_the_cache() {
    for transformed in [
        "First new sentence. Tail is still being dictated",
        "First raw sentence.x Tail is still being dictated",
        "First raw sentence.\n\nTail is still being dictated",
        "First",
        "",
    ] {
        let mut cache = cache_of(&[FIRST]);
        assert!(!cache.retain_if_continuous(transformed), "{transformed:?}");
        assert_invalidated(&mut cache);
    }
}

#[test]
fn tail_only_changes_keep_earlier_chunks() {
    let mut cache = cache_of(&[FIRST, SECOND]);
    for tail in ["One tail.", "A rewritten and longer tail.", ""] {
        assert!(cache.retain_if_continuous(&format!("{FIRST} {SECOND} {tail}")));
    }
    assert_eq!(cache.chunks.len(), 2);
    assert_eq!(cache.epoch, 0);
    assert!(cache.claim());
    assert!(TakeSentenceCache::default().retain_if_continuous("anything"));
}

#[test]
#[serial_test::serial]
fn completion_of_a_request_older_than_the_invalidation_is_never_stored() {
    let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let generation = crate::commands::audio::begin_recording_generation();
    let claimed_epoch = crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
        assert!(lifecycle.sentence_cache.claim());
        let epoch = lifecycle.sentence_cache.epoch;
        // Something was covered, and the text no longer contains it.
        lifecycle.sentence_cache.covered_bytes = 7;
        assert!(!lifecycle.sentence_cache.retain_if_continuous("diverged"));
        epoch
    })
    .expect("test lifecycle");

    record_speculative_outcome(
        generation,
        SpeculativeOutcome::Completed {
            chunk: chunk(FIRST),
            covered_bytes: FIRST.len() + 1,
            epoch: claimed_epoch,
        },
    );
    crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
        assert!(lifecycle.sentence_cache.chunks.is_empty());
        assert_eq!(lifecycle.sentence_cache.covered_bytes, 0);
    })
    .expect("test lifecycle");
    crate::commands::ai_lifecycle::cancel_take(generation);
}

#[test]
fn take_backs_and_deleting_commands_are_back_references() {
    for tail in [
        "No, wait",
        "Wait, no",
        "Monday. Wait, Tuesday.",
        "Wait - Tuesday",
        "delete last sentence",
        "delete the last word",
        "remove last sentence",
        "undo that",
        "Delete that.",
    ] {
        assert!(has_back_reference_cue(tail), "{tail}");
    }
}

#[test]
fn line_breaks_and_ordinary_wait_do_not_disable_speculation() {
    for tail in [
        "our new line of products",
        "new paragraph",
        "I will wait here.",
        "add them to the wait-list",
    ] {
        assert!(!has_back_reference_cue(tail), "{tail}");
    }
}
