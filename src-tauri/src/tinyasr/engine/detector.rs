use std::sync::Arc;

use tinyasr::{lid, Vad};

use crate::tinyasr::catalog::{writes_english, Asset};
use crate::tinyasr::splitter;

/// Minimum probability of a `writes_english` candidate in `tinylid`'s top
/// results for the uncertain EN fallback.
const MIN_FALLBACK_TOP_PROB: f32 = 0.10;

/// Chooses the language of an `auto` take among the declared languages.
pub(crate) struct Detector {
    pub(super) candidates: Vec<String>,
    pub(super) writes_english: Vec<bool>,
    pub(super) last_language: Option<String>,
    /// `None` when there is only one candidate.
    pub(super) lid: Option<Arc<lid::Model>>,
    pub(super) vad: Option<Arc<Vad>>,
}

type Heard<'a> = (Option<(String, f32)>, Vec<(&'a str, f32)>);

/// A shared, lock-free language lock for a held stretch. Both TinyASR and a
/// cross-engine Parakeet session use the same detector.
pub(crate) trait LanguageLock: Send {
    fn lock_spoken(&self, heard: &[f32]) -> Result<Option<String>, &'static str>;
}

impl LanguageLock for Detector {
    fn lock_spoken(&self, heard: &[f32]) -> Result<Option<String>, &'static str> {
        Ok(self.lock_after_speech(heard))
    }
}

impl Detector {
    /// The only language there is to choose.
    pub fn only(&self) -> Option<&str> {
        self.lid.is_none().then(|| self.candidates[0].as_str())
    }

    pub fn candidates(&self) -> &[String] {
        &self.candidates
    }

    pub fn vad(&self) -> Option<Arc<Vad>> {
        self.vad.clone()
    }

    /// Samples of speech in `audio`.
    pub fn speech(&self, audio: &[f32]) -> usize {
        self.vad
            .as_ref()
            .map_or(audio.len(), |vad| splitter::speech_samples(vad, audio))
    }

    fn hear(&self, audio: &[f32]) -> Heard<'_> {
        let candidates: Vec<&str> = self.candidates.iter().map(String::as_str).collect();
        self.lid.as_ref().map_or((None, Vec::new()), |lid| {
            lid.detect_with_top(audio, &candidates, 3, lid::Mode::Fast)
        })
    }

    fn writes_english_for(&self, language: &str) -> bool {
        self.candidates
            .iter()
            .position(|c| c.eq_ignore_ascii_case(language))
            .and_then(|index| self.writes_english.get(index).copied())
            .unwrap_or(false)
    }

    pub fn choose(&self, audio: &[f32]) -> String {
        let (detected, top) = self.hear(audio);
        let last = self.last_language.as_deref();
        let writes_english = |language: &str| self.writes_english_for(language);
        select_auto_language(&self.candidates, last, detected, &top, &writes_english)
    }

    /// The language when the audio has at least 1 s of speech and a 95% lock.
    pub fn lock(&self, audio: &[f32]) -> Option<String> {
        if let Some(only) = self.only() {
            return Some(only.to_owned());
        }
        if audio.is_empty() || self.speech(audio) < splitter::MIN_STRETCH_SPEECH {
            return None;
        }
        self.lock_after_speech(audio)
    }

    /// The 95% relative-share lock for audio whose 1 s speech floor was already
    /// measured (by the splitter). An uncertain English top with a
    /// `writes_english` pack heard uses that pack, matching
    /// `select_auto_language`'s tie-break.
    pub(super) fn lock_after_speech(&self, audio: &[f32]) -> Option<String> {
        let (detected, top) = self.hear(audio);
        if let Some(locked) = locked_candidate(&self.candidates, detected.clone()) {
            return Some(locked);
        }
        let (code, _) = detected?;
        if !code.eq_ignore_ascii_case("en") {
            return None;
        }
        writes_english_fallback(&self.candidates, &top, &|language| {
            self.writes_english_for(language)
        })
    }

    /// The top declared candidate and its restricted relative share.
    pub fn top(&self, audio: &[f32]) -> Option<(String, f32)> {
        let (detected, _) = self.hear(audio);
        detected.map(|(code, share)| {
            let code = match_candidate(&self.candidates, &code)
                .unwrap_or(code.as_str())
                .to_owned();
            (code, share)
        })
    }
}

/// The declared languages, or every installed pack's languages only when none
/// were declared. Ticked languages without an installed pack stay candidates.
pub(super) fn auto_candidates(installed: &[&str], spoken_languages: &[String]) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    for code in spoken_languages {
        let code = code.trim();
        if code.is_empty() || code.eq_ignore_ascii_case("auto") {
            continue;
        }
        if !candidates.iter().any(|c| c.eq_ignore_ascii_case(code)) {
            candidates.push(code.to_owned());
        }
    }
    if !candidates.is_empty() {
        return candidates;
    }
    for code in installed {
        if !candidates.iter().any(|c| c.eq_ignore_ascii_case(code)) {
            candidates.push((*code).to_owned());
        }
    }
    candidates
}

fn match_candidate_index(candidates: &[String], code: &str) -> Option<usize> {
    candidates
        .iter()
        .position(|candidate| lid::code_allows(candidate, code))
}

fn match_candidate<'a>(candidates: &'a [String], code: &str) -> Option<&'a str> {
    match_candidate_index(candidates, code).map(|index| candidates[index].as_str())
}

pub(super) fn candidate_writes_english(installed: &[&Asset], candidates: &[String]) -> Vec<bool> {
    candidates
        .iter()
        .map(|language| {
            writes_english(language, |pack| {
                installed.iter().any(|available| available.id == pack.id)
            })
        })
        .collect()
}

fn writes_english_fallback(
    candidates: &[String],
    top: &[(&str, f32)],
    writes_english: &dyn Fn(&str) -> bool,
) -> Option<String> {
    top.iter().find_map(|(code, prob)| {
        if *prob < MIN_FALLBACK_TOP_PROB {
            return None;
        }
        let index = match_candidate_index(candidates, code)?;
        let candidate = &candidates[index];
        writes_english(candidate).then(|| candidate.clone())
    })
}

pub(super) fn locked_candidate(
    candidates: &[String],
    detected: Option<(String, f32)>,
) -> Option<String> {
    let (code, share) = detected?;
    if share < splitter::LOCK_SHARE {
        return None;
    }
    match_candidate(candidates, &code).map(str::to_owned)
}

pub(super) fn select_auto_language(
    candidates: &[String],
    last_language: Option<&str>,
    detected: Option<(String, f32)>,
    top: &[(&str, f32)],
    writes_english: &dyn Fn(&str) -> bool,
) -> String {
    if let Some((det, share)) = detected {
        let locked = (share >= splitter::LOCK_SHARE)
            .then(|| match_candidate(candidates, &det))
            .flatten();
        if let Some(matched) = locked {
            return matched.to_owned();
        }
        // Uncertain: when English is the top candidate but a pack that also
        // writes English (`bn`, `hi-mr-ur`) is heard, use that pack. It can
        // write some English; the English pack cannot write Bangla or Hindi.
        if det.eq_ignore_ascii_case("en") {
            if let Some(fallback) = writes_english_fallback(candidates, top, writes_english) {
                return fallback;
            }
        }
        if let Some(prev) = last_language.and_then(|p| match_candidate(candidates, p)) {
            return prev.to_owned();
        }
        if let Some(matched) = match_candidate(candidates, &det) {
            return matched.to_owned();
        }
    }
    if let Some(prev) = last_language.and_then(|p| match_candidate(candidates, p)) {
        return prev.to_owned();
    }
    candidates
        .first()
        .map_or_else(|| "en".to_owned(), Clone::clone)
}
