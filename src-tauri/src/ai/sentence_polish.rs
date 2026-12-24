//! Speculative sentence-level Polish for long live-preview dictations.
//!
//! Chunks are cached only after a provider fully answers. Every mismatch —
//! configuration, exact source prefix, cancellation or a self-correction cue in
//! the remaining tail — falls back to the ordinary full-text Polish path.

use sha2::{Digest, Sha256};
use unicode_segmentation::UnicodeSegmentation;

use crate::ai::context_reference::ContextReference;
use crate::ai::prompts::EnhancementPreset;
use crate::ai::repair_cues::{contains_any_phrase, has_repair_wait, word_tokens};
use transcript_text::InlineEditPhraseKind;

pub(crate) const MIN_CHUNK_CHARS: usize = 80;
pub(crate) const MIN_TRAILING_CHARS: usize = 20;
pub(crate) const MAX_CHUNK_CHARS: usize = 1_600;
pub(crate) const MAX_CHUNKS_PER_TAKE: usize = 4;
const MIN_COMMITTED_BYTES: usize = 100;

/// One provider-polished closed-sentence chunk. Never serialized or logged.
pub(crate) struct CachedChunk {
    source: String,
    polished: String,
    fingerprint: ConfigFingerprint,
}

impl std::fmt::Debug for CachedChunk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CachedChunk { redacted }")
    }
}

#[derive(Default)]
pub(crate) struct TakeSentenceCache {
    chunks: Vec<CachedChunk>,
    covered_bytes: usize,
    in_flight: bool,
    attempted: bool,
    disabled: bool,
    /// Bumped on invalidation so an older request cannot publish its chunk.
    epoch: u64,
}

impl TakeSentenceCache {
    fn claim(&mut self) -> bool {
        if self.in_flight || self.disabled || self.chunks.len() >= MAX_CHUNKS_PER_TAKE {
            return false;
        }
        self.in_flight = true;
        self.attempted = true;
        true
    }

    fn finish_in_flight(&mut self) {
        self.in_flight = false;
    }

    fn disable(&mut self) {
        self.disabled = true;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ConfigFingerprint([u8; 32]);

impl std::fmt::Debug for ConfigFingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ConfigFingerprint { redacted }")
    }
}

pub(crate) struct ConfigFingerprintInput<'a> {
    pub(crate) provider: &'a str,
    pub(crate) model: &'a str,
    pub(crate) reasoning_level: Option<&'a str>,
    pub(crate) fast_mode: bool,
    pub(crate) preset: EnhancementPreset,
    pub(crate) output_language: Option<&'a str>,
    pub(crate) transcript_language: Option<&'a str>,
    pub(crate) spoken_punctuation: bool,
    pub(crate) keep_words: bool,
    /// The system prompt before CONTEXT_REFERENCE_INSTRUCTIONS.
    pub(crate) prompt: &'a str,
    pub(crate) indic: Option<&'a transcript_text::scripts::IndicPolishIntent>,
    pub(crate) reference: Option<&'a ContextReference>,
}

impl ConfigFingerprint {
    pub(crate) fn new(input: ConfigFingerprintInput<'_>) -> Self {
        fn bytes(hasher: &mut Sha256, value: &[u8]) {
            hasher.update((value.len() as u64).to_be_bytes());
            hasher.update(value);
        }
        fn text(hasher: &mut Sha256, name: &str, value: &str) {
            bytes(hasher, name.as_bytes());
            bytes(hasher, value.as_bytes());
        }
        fn option(hasher: &mut Sha256, name: &str, value: Option<&str>) {
            bytes(hasher, name.as_bytes());
            match value {
                Some(value) => {
                    hasher.update([1]);
                    bytes(hasher, value.as_bytes());
                }
                None => hasher.update([0]),
            }
        }
        fn boolean(hasher: &mut Sha256, name: &str, value: bool) {
            bytes(hasher, name.as_bytes());
            hasher.update([u8::from(value)]);
        }

        let mut hasher = Sha256::new();
        text(&mut hasher, "provider", input.provider);
        text(&mut hasher, "model", input.model);
        option(&mut hasher, "reasoning_level", input.reasoning_level);
        boolean(&mut hasher, "fast_mode", input.fast_mode);
        text(&mut hasher, "preset", &format!("{:?}", input.preset));
        option(&mut hasher, "output_language", input.output_language);
        option(
            &mut hasher,
            "transcript_language",
            input.transcript_language,
        );
        boolean(&mut hasher, "spoken_punctuation", input.spoken_punctuation);
        boolean(&mut hasher, "keep_words", input.keep_words);
        let prompt = input
            .prompt
            .strip_suffix(crate::ai::context_reference::CONTEXT_REFERENCE_INSTRUCTIONS)
            .unwrap_or(input.prompt);
        text(&mut hasher, "prompt", prompt);
        bytes(&mut hasher, b"indic");
        if let Some(intent) = input.indic {
            hasher.update([1]);
            bytes(&mut hasher, format!("{intent:?}").as_bytes());
        } else {
            hasher.update([0]);
        }
        bytes(&mut hasher, b"reference");
        if let Some(reference) = input.reference {
            hasher.update([1]);
            bytes(&mut hasher, reference.before_cursor.as_bytes());
            bytes(&mut hasher, reference.selection.as_bytes());
        } else {
            hasher.update([0]);
        }
        Self(hasher.finalize().into())
    }
}

pub(crate) struct CachedPrefixMatch<'a> {
    pub(crate) polished_prefix: String,
    pub(crate) tail: &'a str,
    pub(crate) separator_before_tail: &'static str,
    pub(crate) chunks_hit: usize,
    pub(crate) cached_source_chars: usize,
}

impl CachedPrefixMatch<'_> {
    pub(crate) fn empty_tail_result(
        self,
        provider_id: String,
        model_id: String,
    ) -> Option<crate::ai::contract::AiPolishResult> {
        self.tail
            .is_empty()
            .then_some(crate::ai::contract::AiPolishResult {
                output_text: self.polished_prefix,
                provider_id,
                model_id,
                duration_ms: 0,
                fast_mode_fallback: false,
            })
    }
}

/// Content-free reason a stop-time cache lookup could not reuse a prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CacheMissReason {
    NoSession,
    Ineligible,
    EmptyCache,
    FingerprintMismatch,
    PrefixMismatch,
    BackrefBailout,
}

impl CacheMissReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::NoSession => "no_session",
            Self::Ineligible => "ineligible",
            Self::EmptyCache => "empty_cache",
            Self::FingerprintMismatch => "fingerprint_mismatch",
            Self::PrefixMismatch => "prefix_mismatch",
            Self::BackrefBailout => "backref_bailout",
        }
    }
}

pub(crate) enum CacheLookupOutcome<'a> {
    Hit(CachedPrefixMatch<'a>),
    Miss(CacheMissReason),
}

fn closing_boundary_end(text: &str, terminator_end: usize) -> usize {
    let mut end = terminator_end;
    while let Some(ch) = text[end..].chars().next() {
        if !matches!(ch, '"' | '\'' | '”' | '’' | ')') {
            break;
        }
        end += ch.len_utf8();
    }
    end
}

fn dot_exception(text: &str, dot: usize) -> bool {
    if text[..dot].ends_with('.') || text[dot + 1..].starts_with('.') {
        return true;
    }
    let before = &text[..dot];
    let Some(previous) = before.chars().next_back() else {
        return false;
    };
    if previous.is_ascii_digit() {
        return true;
    }
    let token_start = before
        .char_indices()
        .rev()
        .take_while(|(_, ch)| ch.is_ascii_alphanumeric() || *ch == '.')
        .last()
        .map(|(index, _)| index)
        .unwrap_or(before.len());
    let token = &before[token_start..];
    if matches!(
        token.to_ascii_lowercase().as_str(),
        "mr" | "mrs"
            | "ms"
            | "dr"
            | "prof"
            | "sr"
            | "jr"
            | "st"
            | "vs"
            | "etc"
            | "inc"
            | "ltd"
            | "no"
            | "fig"
    ) {
        return true;
    }
    previous.is_ascii_alphabetic()
        && (token.chars().count() == 1
            || (token.contains('.')
                && token.split('.').all(|part| {
                    part.len() == 1 && part.starts_with(|ch: char| ch.is_ascii_alphabetic())
                })))
}

fn sentence_words(text: &str) -> usize {
    text.unicode_words().count()
}

/// Furthest closed sentence prefix beginning at `already_covered_bytes`.
///
/// The returned slice ends after the closing punctuation/quote and excludes
/// the whitespace separator. It is never cut unless at least
/// `min_trailing_chars` of active text follows that separator.
pub(crate) fn extract_closed_prefix(
    text: &str,
    already_covered_bytes: usize,
    min_chunk_chars: usize,
    min_trailing_chars: usize,
) -> Option<&str> {
    if already_covered_bytes > text.len() || !text.is_char_boundary(already_covered_bytes) {
        return None;
    }
    let mut furthest_end = None;
    for (relative, ch) in text[already_covered_bytes..].char_indices() {
        if !matches!(ch, '.' | '!' | '?' | '।' | '。' | '！' | '？') {
            continue;
        }
        let terminator = already_covered_bytes + relative;
        if ch == '.' && dot_exception(text, terminator) {
            continue;
        }
        let end = closing_boundary_end(text, terminator + ch.len_utf8());
        let after = &text[end..];
        if !after.chars().next().is_some_and(char::is_whitespace) {
            continue;
        }
        let trailing_start = end
            + after
                .char_indices()
                .find(|(_, ch)| !ch.is_whitespace())
                .map(|(index, _)| index)
                .unwrap_or(after.len());
        if text[trailing_start..].chars().count() < min_trailing_chars {
            continue;
        }
        let chunk = &text[already_covered_bytes..end];
        let chunk_chars = chunk.chars().count();
        if chunk_chars > MAX_CHUNK_CHARS {
            break;
        }
        if chunk_chars >= min_chunk_chars && sentence_words(chunk) >= 8 {
            furthest_end = Some(end);
        }
    }
    furthest_end.map(|end| &text[already_covered_bytes..end])
}

fn word_char(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}

/// Whether `tail` may take back something already said. Line breaks are
/// forward formatting, so they are deliberately not cues.
pub(crate) fn has_back_reference_cue(tail: &str) -> bool {
    const CUES: &[&str] = &[
        "never mind",
        "nevermind",
        "actually",
        "wait no",
        "cancel that",
        "forget that",
        "change that",
        "make that",
        "undo that",
        "delete that",
        "instead",
        "correction",
        "i mean",
        "no wait",
    ];
    let lower = tail.to_lowercase();
    let words = word_tokens(&lower);
    contains_any_phrase(&words, CUES)
        || InlineEditPhraseKind::Deleting.found_in(&words)
        || has_repair_wait(&lower)
}

fn leading_whitespace_len(text: &str) -> usize {
    text.char_indices()
        .find(|(_, ch)| !ch.is_whitespace())
        .map(|(index, _)| index)
        .unwrap_or(text.len())
}

fn source_end_boundary(text: &str, end: usize) -> bool {
    text[end..].chars().next().is_none_or(|ch| !word_char(ch))
}

/// Classify consecutive cached chunks at the start of the authoritative input.
/// A later mismatch stops the walk; already-matched chunks remain usable.
pub(crate) fn classify_cached_prefix<'a>(
    final_polish_input: &'a str,
    chunks: &[CachedChunk],
    expected_fingerprint: &ConfigFingerprint,
) -> CacheLookupOutcome<'a> {
    if chunks.is_empty() {
        return CacheLookupOutcome::Miss(CacheMissReason::EmptyCache);
    }

    let mut remaining = final_polish_input;
    let mut polished_prefix = String::new();
    let mut separator = "";
    let mut chunks_hit = 0;
    let mut cached_source_chars = 0;
    let mut first_miss = CacheMissReason::PrefixMismatch;

    for chunk in chunks {
        if chunk.fingerprint != *expected_fingerprint {
            first_miss = CacheMissReason::FingerprintMismatch;
            break;
        }
        if chunk.source.is_empty()
            || !remaining.starts_with(&chunk.source)
            || !source_end_boundary(remaining, chunk.source.len())
        {
            first_miss = CacheMissReason::PrefixMismatch;
            break;
        }
        if chunks_hit != 0 {
            polished_prefix.push_str(separator);
        }
        polished_prefix.push_str(&chunk.polished);
        chunks_hit += 1;
        cached_source_chars += chunk.source.chars().count();
        remaining = &remaining[chunk.source.len()..];

        let whitespace = leading_whitespace_len(remaining);
        if whitespace == 0 {
            separator = "";
        } else {
            separator = if remaining[..whitespace].contains("\n\n") {
                "\n\n"
            } else {
                " "
            };
            remaining = &remaining[whitespace..];
        }
    }

    if chunks_hit == 0 {
        return CacheLookupOutcome::Miss(first_miss);
    }
    if has_back_reference_cue(remaining) {
        return CacheLookupOutcome::Miss(CacheMissReason::BackrefBailout);
    }
    CacheLookupOutcome::Hit(CachedPrefixMatch {
        polished_prefix,
        tail: remaining,
        separator_before_tail: separator,
        chunks_hit,
        cached_source_chars,
    })
}

/// Match consecutive cached chunks at the start of the authoritative input.
/// A later mismatch stops the walk; already-matched chunks remain usable.
#[cfg(test)]
pub(crate) fn match_cached_prefix<'a>(
    final_polish_input: &'a str,
    chunks: &[CachedChunk],
    expected_fingerprint: &ConfigFingerprint,
) -> Option<CachedPrefixMatch<'a>> {
    match classify_cached_prefix(final_polish_input, chunks, expected_fingerprint) {
        CacheLookupOutcome::Hit(hit) => Some(hit),
        CacheLookupOutcome::Miss(_) => None,
    }
}

fn stop_cache_eligible(
    generation: u64,
    provider: &str,
    preset: EnhancementPreset,
    needs_output_language_transform: bool,
    indic: Option<&transcript_text::scripts::IndicPolishIntent>,
    reference: Option<&ContextReference>,
) -> bool {
    generation != 0
        && !crate::recording::headless::is(generation)
        && !crate::recording::queue::is_command(generation)
        && preset == EnhancementPreset::CleanDictation
        && crate::ai::catalog::runtime_kind(provider) != Some("agent_cli")
        && !needs_output_language_transform
        && indic.is_none()
        && reference.is_none_or(|reference| reference.selection.is_empty())
}

/// Consume completed chunks once, without waiting for any speculative request
/// still in flight. The caller must already have built the exact stop-time
/// fingerprint from its final provider, prompt, language and cursor reference.
#[allow(clippy::too_many_arguments)]
pub(crate) fn take_cached_prefix_with_prewarm<'a>(
    generation: u64,
    final_polish_input: &'a str,
    expected_fingerprint: &ConfigFingerprint,
    provider: &str,
    preset: EnhancementPreset,
    needs_output_language_transform: bool,
    indic: Option<&transcript_text::scripts::IndicPolishIntent>,
    reference: Option<&ContextReference>,
) -> (CacheLookupOutcome<'a>, bool) {
    let eligible = stop_cache_eligible(
        generation,
        provider,
        preset,
        needs_output_language_transform,
        indic,
        reference,
    );
    let Some((prewarm_exists, chunks)) =
        crate::commands::ai_lifecycle::with_lifecycle(generation, |lifecycle| {
            let prewarm_exists = !lifecycle.sentence_cache.chunks.is_empty()
                || lifecycle.sentence_cache.in_flight
                || lifecycle.sentence_cache.attempted
                || lifecycle.sentence_cache.disabled
                || lifecycle.sentence_cache.covered_bytes > 0;
            let chunks = if eligible {
                std::mem::take(&mut lifecycle.sentence_cache.chunks)
            } else {
                Vec::new()
            };
            (prewarm_exists, chunks)
        })
    else {
        return (
            CacheLookupOutcome::Miss(if eligible {
                CacheMissReason::NoSession
            } else {
                CacheMissReason::Ineligible
            }),
            false,
        );
    };
    if !eligible {
        return (
            CacheLookupOutcome::Miss(CacheMissReason::Ineligible),
            prewarm_exists,
        );
    }
    (
        classify_cached_prefix(final_polish_input, &chunks, expected_fingerprint),
        prewarm_exists,
    )
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub(crate) fn take_cached_prefix_outcome<'a>(
    generation: u64,
    final_polish_input: &'a str,
    expected_fingerprint: &ConfigFingerprint,
    provider: &str,
    preset: EnhancementPreset,
    needs_output_language_transform: bool,
    indic: Option<&transcript_text::scripts::IndicPolishIntent>,
    reference: Option<&ContextReference>,
) -> CacheLookupOutcome<'a> {
    take_cached_prefix_with_prewarm(
        generation,
        final_polish_input,
        expected_fingerprint,
        provider,
        preset,
        needs_output_language_transform,
        indic,
        reference,
    )
    .0
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub(crate) fn take_cached_prefix<'a>(
    generation: u64,
    final_polish_input: &'a str,
    expected_fingerprint: &ConfigFingerprint,
    provider: &str,
    preset: EnhancementPreset,
    needs_output_language_transform: bool,
    indic: Option<&transcript_text::scripts::IndicPolishIntent>,
    reference: Option<&ContextReference>,
) -> Option<CachedPrefixMatch<'a>> {
    match take_cached_prefix_outcome(
        generation,
        final_polish_input,
        expected_fingerprint,
        provider,
        preset,
        needs_output_language_transform,
        indic,
        reference,
    ) {
        CacheLookupOutcome::Hit(hit) => Some(hit),
        CacheLookupOutcome::Miss(_) => None,
    }
}

mod cache_continuity;
mod stop;
mod worker;

pub(crate) use stop::execute_stop_polish;
pub(crate) use worker::on_committed_preview;

#[cfg(test)]
#[path = "sentence_polish_tests.rs"]
mod tests;
