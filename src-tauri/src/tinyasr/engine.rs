use super::{
    catalog::{matching, CATALOG},
    manager,
};
use crate::{transcription::request::CancellationToken, writing::WritingSettings};
use std::{
    path::Path,
    sync::{LazyLock, Mutex, MutexGuard},
};
use tinyasr::{lid, Models, Transcription};

pub(crate) const DEFAULT_CONTEXT_SCORE: f32 = 1.8;
pub(crate) const MIN_AUTO_LID_PROB: f32 = 0.55;

#[derive(Default)]
pub struct TinyAsrEngine {
    resident: Option<(&'static str, Models)>,
    last_language: Option<String>,
    lid: Option<lid::Model>,
    closed: bool,
}
static ENGINE: LazyLock<Mutex<TinyAsrEngine>> = LazyLock::new(Default::default);
pub fn lock() -> MutexGuard<'static, TinyAsrEngine> {
    ENGINE.lock().unwrap_or_else(|e| e.into_inner())
}

fn context_phrases(settings: &WritingSettings, language: &str) -> Vec<String> {
    crate::writing::effective_vocabulary_terms(settings, Some(language))
        .into_iter()
        .filter(|s| !s.trim().is_empty() && s.len() <= 256)
        .take(256)
        .collect()
}

fn select_auto_language(
    candidates: &[&str],
    last_language: Option<&str>,
    detected: Option<(String, f32)>,
) -> String {
    let first = candidates.first().copied().unwrap_or("en");
    if let Some((ref det, prob)) = detected {
        if prob >= MIN_AUTO_LID_PROB {
            if let Some(&matched) = candidates.iter().find(|c| c.eq_ignore_ascii_case(det)) {
                return matched.to_owned();
            }
            return det.clone();
        }
        if let Some(prev) = last_language.filter(|p| candidates.contains(p)) {
            return prev.to_owned();
        }
        // Low-confidence "en" (< 0.55) on cold start with a non-English pack installed is the
        // classic Banglish / code-switching signature (e.g. prob ~0.36): prefer the installed
        // non-English pack (which carries Latin BPE pieces for technical terms alongside native script).
        if det.eq_ignore_ascii_case("en") {
            if let Some(&non_en) = candidates.iter().find(|c| !c.eq_ignore_ascii_case("en")) {
                return non_en.to_owned();
            }
        }
    }
    if let Some(prev) = last_language.filter(|p| candidates.contains(p)) {
        return prev.to_owned();
    }
    first.to_owned()
}

impl TinyAsrEngine {
    pub fn unload(&mut self) {
        self.lid = None;
        self.resident = None;
        self.last_language = None;
    }
    pub fn shutdown(&mut self) {
        self.closed = true;
        self.unload();
    }
    pub fn decode(
        &mut self,
        dir: &Path,
        audio: &[f32],
        requested: &str,
        settings: &WritingSettings,
        cancel: &CancellationToken,
    ) -> Result<(String, String), &'static str> {
        if self.closed || cancel.is_cancelled() {
            return Err("Transcription cancelled");
        }
        let available = manager::installed(dir);
        let threads = std::thread::available_parallelism()
            .map_or(2, usize::from)
            .clamp(2, 4);
        let vad = CATALOG.shared.silero_vad.path(dir);
        let missing = "Download a matching TinyASR pack in Transcription.";
        let language = if requested == "auto" {
            let mut candidates: Vec<&str> = Vec::new();
            for code in available
                .iter()
                .flat_map(|p| p.languages.iter().map(String::as_str))
            {
                if !candidates.contains(&code) {
                    candidates.push(code);
                }
            }
            let first = *candidates.first().ok_or(missing)?;
            if candidates.len() == 1 {
                first.to_owned()
            } else {
                if self.lid.is_none() {
                    let error = "Cannot load TinyASR language detection";
                    let mut lid = lid::Model::from_file(CATALOG.shared.tinylid.path(dir))
                        .map_err(|_| error)?;
                    lid.set_vad(&std::fs::read(&vad).map_err(|_| error)?)
                        .map_err(|_| error)?;
                    lid.set_threads(threads);
                    self.lid = Some(lid);
                }
                let detected = self.lid.as_ref().and_then(|m| m.detect(audio, &candidates));
                select_auto_language(&candidates, self.last_language.as_deref(), detected)
            }
        } else {
            requested.to_owned()
        };
        let pack =
            matching(&language, |p| available.iter().any(|a| a.id == p.id)).ok_or(missing)?;
        if self.resident.as_ref().is_none_or(|(id, _)| *id != pack.id) {
            self.resident = None;
            let mut models =
                Models::load_file(pack.path(dir), vad).map_err(|_| "Cannot load TinyASR pack")?;
            models.set_threads(threads);
            self.resident = Some((&pack.id, models));
        }
        self.last_language = Some(language.clone());
        let (_, models) = self.resident.as_ref().ok_or(missing)?;
        let mut tr =
            Transcription::new(models, &language, 2).map_err(|_| "Unsupported TinyASR language")?;
        let phrases = context_phrases(settings, &language);
        if !phrases.is_empty() {
            tr.set_context_phrases(
                &phrases.iter().map(String::as_str).collect::<Vec<_>>(),
                DEFAULT_CONTEXT_SCORE,
            );
        }
        let mut text = String::new();
        let mut append = |word: tinyasr::Word| {
            if !text.is_empty()
                && !word.join
                && !text.ends_with('\n')
                && !word.text.starts_with('\n')
            {
                text.push(' ');
            }
            text.push_str(&word.text);
        };
        for chunk in audio.chunks(16000) {
            if cancel.is_cancelled() {
                return Err("Transcription cancelled");
            }
            tr.push(chunk);
            tr.by_ref().flatten().for_each(&mut append);
        }
        tr.finish();
        tr.flatten().for_each(append);
        Ok((text.trim().to_owned(), language))
    }
}

#[cfg(test)]
mod tests {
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
            select_auto_language(&cands, Some("bn"), Some(("en".into(), 0.91))),
            "en"
        );
        assert_eq!(
            select_auto_language(&cands, Some("en"), Some(("bn".into(), 0.55))),
            "bn"
        );
        // Low-confidence Banglish code-switching (("en", 0.3586) < 0.55) never misroutes to "en":
        // preserves active `bn` pack or chooses installed non-English `bn` pack on cold start.
        assert_eq!(
            select_auto_language(&cands, Some("bn"), Some(("en".into(), 0.3586))),
            "bn"
        );
        assert_eq!(
            select_auto_language(&["en", "bn"], None, Some(("en".into(), 0.3586))),
            "bn"
        );
        assert_eq!(
            select_auto_language(&["bn", "en"], None, Some(("en".into(), 0.54))),
            "bn"
        );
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
}
