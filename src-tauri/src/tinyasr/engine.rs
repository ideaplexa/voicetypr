use super::{
    catalog::{matching, CATALOG},
    manager, splitter,
};
use crate::{transcription::request::CancellationToken, writing::WritingSettings};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, LazyLock, Mutex, MutexGuard,
    },
};
use tinyasr::{Models, Transcription};

mod detector;
mod lru;

pub(crate) use detector::Detector;
pub(crate) use detector::LanguageLock;
use detector::{auto_candidates, candidate_writes_english};
#[cfg(test)]
use detector::{locked_candidate, select_auto_language};
use lru::Lru;

pub(crate) const DEFAULT_CONTEXT_SCORE: f32 = 1.8;
/// Packs kept loaded between takes.
const MAX_RESIDENT: usize = 2;

pub struct TinyAsrEngine {
    resident: Lru<&'static str, Arc<Models>>,
    last_language: Option<String>,
    last_language_generation: u64,
    lid: Option<Arc<tinyasr::lid::Model>>,
    vad: Option<Arc<tinyasr::Vad>>,
    closed: bool,
    /// Tripped by [`unload`](TinyAsrEngine::unload), so a live session never
    /// keeps an unloaded pack in memory. Every load after it gets a new one.
    revoked: Arc<AtomicBool>,
}

impl Default for TinyAsrEngine {
    fn default() -> Self {
        Self {
            resident: Lru::new(MAX_RESIDENT),
            last_language: None,
            last_language_generation: 0,
            lid: None,
            vad: None,
            closed: false,
            revoked: Arc::default(),
        }
    }
}

/// Beam of the batch decode and of a live session: their text must match.
pub(super) const BEAM: usize = 2;
const MISSING: &str = "Download a matching TinyASR pack in Transcription.";

/// A loaded pack that outlives the engine lock.
pub(super) struct Loaded {
    pub models: Arc<Models>,
    pub revoked: Arc<AtomicBool>,
}

fn threads() -> usize {
    std::thread::available_parallelism()
        .map_or(2, usize::from)
        .clamp(2, 4)
}
static ENGINE: LazyLock<Mutex<TinyAsrEngine>> = LazyLock::new(Default::default);
pub fn lock() -> MutexGuard<'static, TinyAsrEngine> {
    ENGINE.lock().unwrap_or_else(|e| e.into_inner())
}
pub fn try_lock() -> Option<MutexGuard<'static, TinyAsrEngine>> {
    ENGINE.try_lock().ok()
}

pub(crate) fn context_phrases(settings: &WritingSettings, language: &str) -> Vec<String> {
    crate::writing::effective_vocabulary_terms(settings, Some(language))
        .into_iter()
        .filter(|s| !s.trim().is_empty() && s.len() <= 256)
        .take(256)
        .collect()
}

/// Joins two stretches' text with a space unless one side starts or ends with a
/// line break.
pub(super) fn join_text(overall: &mut String, piece: &str) {
    let piece = piece.trim();
    if piece.is_empty() {
        return;
    }
    if !overall.is_empty() && !overall.ends_with('\n') && !piece.starts_with('\n') {
        overall.push(' ');
    }
    overall.push_str(piece);
}

impl TinyAsrEngine {
    pub fn unload(&mut self) {
        std::mem::take(&mut self.revoked).store(true, Ordering::SeqCst);
        self.lid = None;
        self.vad = None;
        self.resident.clear();
        self.last_language = None;
        self.last_language_generation = 0;
    }
    pub fn shutdown(&mut self) {
        self.closed = true;
        self.unload();
    }

    /// The token tripped when the loaded packs are unloaded. A cross-engine
    /// live session shares it so unloading ends that session too.
    pub(crate) fn revocation(&self) -> Arc<AtomicBool> {
        self.revoked.clone()
    }

    /// Drops cached packs down to `keep` (most recently used kept), returning
    /// how many packs were unloaded. Used by memory-pressure eviction.
    pub fn evict_packs(&mut self, keep: usize) -> usize {
        let dropped = self.resident.retain_recent(keep);
        if dropped > 0 {
            log::info!(
                "TinyASR packs unloaded: dropped={dropped} kept={}",
                self.resident.len()
            );
        }
        dropped
    }

    /// Remembers what an accepted live transcript was spoken in, unless the
    /// pack was unloaded or a newer take has already updated the language.
    pub fn remember_language(
        &mut self,
        language: String,
        revoked: &Arc<AtomicBool>,
        generation: u64,
    ) {
        if !self.closed
            && !revoked.load(Ordering::SeqCst)
            && Arc::ptr_eq(&self.revoked, revoked)
            && generation >= self.last_language_generation
        {
            self.last_language = Some(language);
            self.last_language_generation = generation;
        }
    }

    pub fn note_decode_generation(&mut self, generation: Option<u64>) {
        if let Some(generation) = generation {
            self.last_language_generation = self.last_language_generation.max(generation);
        }
    }

    pub(super) fn detector(
        &mut self,
        dir: &Path,
        spoken_languages: &[String],
    ) -> Result<Detector, &'static str> {
        self.detector_cancellable(dir, spoken_languages, || false)
    }

    fn detector_cancellable(
        &mut self,
        dir: &Path,
        spoken_languages: &[String],
        cancelled: impl Fn() -> bool,
    ) -> Result<Detector, &'static str> {
        if self.closed || cancelled() {
            return Err("Transcription cancelled");
        }
        let installed = manager::installed(dir);
        let installed_codes: Vec<&str> = installed
            .iter()
            .flat_map(|p| p.languages.iter().map(String::as_str))
            .collect();
        let candidates = auto_candidates(&installed_codes, spoken_languages);
        if candidates.is_empty() {
            return Err(MISSING);
        }
        let writes_english = candidate_writes_english(&installed, &candidates);
        if candidates.len() == 1 {
            return Ok(Detector {
                candidates,
                writes_english,
                last_language: self.last_language.clone(),
                lid: None,
                vad: None,
            });
        }
        let error = "Cannot load TinyASR language detection";
        if self.lid.is_none() || self.vad.is_none() {
            let bytes = std::fs::read(CATALOG.shared.silero_vad.path(dir)).map_err(|_| error)?;
            if self.closed || cancelled() {
                return Err("Transcription cancelled");
            }
            if self.vad.is_none() {
                let vad = tinyasr::Vad::from_onnx(&bytes).map_err(|_| error)?;
                self.vad = Some(Arc::new(vad));
            }
            if self.closed || cancelled() {
                return Err("Transcription cancelled");
            }
            if self.lid.is_none() {
                let mut lid = tinyasr::lid::Model::from_file(CATALOG.shared.tinylid.path(dir))
                    .map_err(|_| error)?;
                lid.set_vad(&bytes).map_err(|_| error)?;
                lid.set_threads(threads());
                self.lid = Some(Arc::new(lid));
            }
            if self.closed || cancelled() {
                return Err("Transcription cancelled");
            }
        }
        Ok(Detector {
            candidates,
            writes_english,
            last_language: self.last_language.clone(),
            lid: self.lid.clone(),
            vad: self.vad.clone(),
        })
    }

    /// The pack for `language`, kept in the LRU cache for the next take.
    pub(super) fn load(&mut self, dir: &Path, language: &str) -> Result<Loaded, &'static str> {
        if self.closed {
            return Err("Transcription cancelled");
        }
        let available = manager::installed(dir);
        let Some(pack) = matching(language, |p| available.iter().any(|a| a.id == p.id)) else {
            log::warn!("TinyASR: no installed pack for language={language}");
            return Err(MISSING);
        };
        let id: &'static str = pack.id.as_str();
        let resident = self.resident.touch(&id).cloned();
        let models = match resident {
            Some(models) => models,
            None => {
                let vad = CATALOG.shared.silero_vad.path(dir);
                let mut models = Models::load_file(pack.path(dir), vad)
                    .map_err(|_| "Cannot load TinyASR pack")?;
                models.set_threads(threads());
                let models = Arc::new(models);
                if let Some((evicted, _)) = self.resident.insert(id, models.clone()) {
                    log::info!("TinyASR pack evicted from cache: id={evicted}");
                }
                models
            }
        };
        Ok(Loaded {
            models,
            revoked: self.revoked.clone(),
        })
    }

    /// Warms the detector and the likeliest pack at key-down. Never fails a take.
    pub fn warm(
        &mut self,
        dir: &Path,
        requested: &str,
        spoken_languages: &[String],
        cancelled: impl Fn() -> bool,
    ) -> Result<(), &'static str> {
        if self.closed || cancelled() {
            return Err("Transcription cancelled");
        }
        if !requested.is_empty() && requested != "auto" {
            if cancelled() {
                return Err("Transcription cancelled");
            }
            self.load(dir, requested)?;
            return Ok(());
        }
        let detector = self.detector_cancellable(dir, spoken_languages, &cancelled)?;
        if cancelled() {
            return Err("Transcription cancelled");
        }
        if let Some(only) = detector.only() {
            let only = only.to_owned();
            self.load(dir, &only)?;
            return Ok(());
        }
        let available = manager::installed(dir);
        let installed = |language: &str| {
            matching(language, |p| available.iter().any(|a| a.id == p.id)).is_some()
        };
        let last = self.last_language.clone();
        let pick = last
            .as_deref()
            .filter(|language| {
                detector
                    .candidates()
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(language))
            })
            .filter(|language| installed(language))
            .map(str::to_owned)
            .or_else(|| {
                detector
                    .candidates()
                    .iter()
                    .map(String::as_str)
                    .find(|language| installed(language))
                    .map(str::to_owned)
            });
        if let Some(language) = pick {
            if cancelled() {
                return Err("Transcription cancelled");
            }
            self.load(dir, &language)?;
        }
        Ok(())
    }

    pub fn decode(
        &mut self,
        dir: &Path,
        audio: &[f32],
        requested: &str,
        spoken_languages: &[String],
        settings: &WritingSettings,
        cancel: &CancellationToken,
    ) -> Result<(String, String), &'static str> {
        if self.closed || cancel.is_cancelled() {
            return Err("Transcription cancelled");
        }
        if requested != "auto" {
            let text = self.transcribe(dir, audio, requested, settings, cancel)?;
            if !text.is_empty() {
                self.last_language = Some(requested.to_owned());
            }
            return Ok((text, requested.to_owned()));
        }
        let detector = self.detector(dir, spoken_languages)?;
        if let Some(only) = detector.only() {
            let only = only.to_owned();
            let text = self.transcribe(dir, audio, &only, settings, cancel)?;
            if !text.is_empty() {
                self.last_language = Some(only.clone());
            }
            return Ok((text, only));
        }
        let initial = detector.choose(audio);
        let Some(vad) = detector.vad() else {
            let text = self.transcribe(dir, audio, &initial, settings, cancel)?;
            if !text.is_empty() {
                self.last_language = Some(initial.clone());
            }
            return Ok((text, initial));
        };
        let stretches = splitter::split(Box::new(splitter::Silero::new(vad)), audio);
        if stretches.is_empty() {
            let text = self.transcribe(dir, audio, &initial, settings, cancel)?;
            if !text.is_empty() {
                self.last_language = Some(initial.clone());
            }
            return Ok((text, initial));
        }
        let languages = splitter::stretch_languages(&stretches, &initial, |stretch| {
            detector.top(&audio[stretch.start..stretch.end])
        });
        let mut text = String::new();
        let mut speech: Vec<(String, usize)> = Vec::new();
        let mut switches = 0usize;
        let mut previous: Option<&str> = None;
        for (stretch, language) in stretches.iter().zip(&languages) {
            if self.closed || cancel.is_cancelled() {
                return Err("Transcription cancelled");
            }
            if let Some(prev) = previous.filter(|prev| *prev != language) {
                switches += 1;
                log::info!(
                    "TinyASR stop language switch: from={prev} to={language} switches={switches}"
                );
            }
            previous = Some(language);
            if let Some((_, total)) = speech.iter_mut().find(|(l, _)| l == language) {
                *total += stretch.speech;
            } else {
                speech.push((language.clone(), stretch.speech));
            }
            let piece = self.transcribe(
                dir,
                &audio[stretch.start..stretch.end],
                language,
                settings,
                cancel,
            )?;
            join_text(&mut text, &piece);
        }
        let text = text.trim().to_owned();
        let dominant = speech
            .iter()
            .max_by_key(|(_, samples)| *samples)
            .map_or_else(|| initial.clone(), |(language, _)| language.clone());
        if !text.is_empty() {
            self.last_language = Some(dominant.clone());
        }
        log::info!(
            "TinyASR stop auto: stretches={} switches={switches} language={dominant}",
            stretches.len()
        );
        Ok((text, dominant))
    }

    fn transcribe(
        &mut self,
        dir: &Path,
        audio: &[f32],
        language: &str,
        settings: &WritingSettings,
        cancel: &CancellationToken,
    ) -> Result<String, &'static str> {
        if self.closed || cancel.is_cancelled() {
            return Err("Transcription cancelled");
        }
        let models = self.load(dir, language)?.models;
        let mut tr = Transcription::new(&models, language, BEAM)
            .map_err(|_| "Unsupported TinyASR language")?;
        let phrases = context_phrases(settings, language);
        if !phrases.is_empty() {
            tr.set_context_phrases(
                &phrases.iter().map(String::as_str).collect::<Vec<_>>(),
                DEFAULT_CONTEXT_SCORE,
            );
        }
        let mut last = None;
        let (text, _) = collect_and_commit(
            &mut last,
            self.closed,
            language.to_owned(),
            audio,
            cancel,
            |chunk, append| match chunk {
                Some(c) => {
                    tr.push(c);
                    tr.by_ref().flatten().for_each(append);
                }
                None => {
                    tr.finish();
                    tr.by_ref().flatten().for_each(append);
                }
            },
        )?;
        Ok(text)
    }
}

pub(super) fn append_word(text: &mut String, word: &tinyasr::Word) {
    if !text.is_empty() && !word.join && !text.ends_with('\n') && !word.text.starts_with('\n') {
        text.push(' ');
    }
    text.push_str(&word.text);
}

fn collect_and_commit(
    last_language: &mut Option<String>,
    closed: bool,
    language: String,
    audio: &[f32],
    cancel: &CancellationToken,
    mut step: impl FnMut(Option<&[f32]>, &mut dyn FnMut(tinyasr::Word)),
) -> Result<(String, String), &'static str> {
    let mut text = String::new();
    let mut append = |word: tinyasr::Word| append_word(&mut text, &word);
    for chunk in audio.chunks(16000) {
        if closed || cancel.is_cancelled() {
            return Err("Transcription cancelled");
        }
        step(Some(chunk), &mut append);
    }
    if closed || cancel.is_cancelled() {
        return Err("Transcription cancelled");
    }
    step(None, &mut append);
    if closed || cancel.is_cancelled() {
        return Err("Transcription cancelled");
    }
    let final_text = text.trim().to_owned();
    if !final_text.is_empty() {
        *last_language = Some(language.clone());
    }
    Ok((final_text, language))
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
