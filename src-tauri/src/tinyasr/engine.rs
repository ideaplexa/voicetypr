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

#[derive(Default)]
pub struct TinyAsrEngine {
    resident: Option<(&'static str, Models)>,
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

impl TinyAsrEngine {
    pub fn unload(&mut self) {
        self.lid = None;
        self.resident = None;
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
            let candidates: Vec<_> = available
                .iter()
                .flat_map(|p| p.languages.iter().map(String::as_str))
                .collect();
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
                self.lid
                    .as_ref()
                    .and_then(|m| m.detect(audio, &candidates))
                    .map(|d| d.0)
                    .unwrap_or_else(|| first.to_owned())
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
        let (_, models) = self.resident.as_ref().ok_or(missing)?;
        let mut tr =
            Transcription::new(models, &language, 2).map_err(|_| "Unsupported TinyASR language")?;
        let phrases = context_phrases(settings, &language);
        if !phrases.is_empty() {
            tr.set_context_phrases(&phrases.iter().map(String::as_str).collect::<Vec<_>>(), 1.0);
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
