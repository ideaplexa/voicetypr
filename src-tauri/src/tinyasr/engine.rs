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

/// Minimum Banglish secondary probability for Bengali in `tinylid` top-3 to override a low-confidence (< 0.55) English result.
const MIN_BANGLISH_BN_TOP_PROB: f32 = 0.10;

fn match_candidate<'a>(candidates: &[&'a str], code: &str) -> Option<&'a str> {
    candidates
        .iter()
        .copied()
        .find(|c| lid::code_allows(c, code))
}

fn select_auto_language(
    candidates: &[&str],
    last_language: Option<&str>,
    detected: Option<(String, f32)>,
    top: &[(&str, f32)],
) -> String {
    let first = candidates.first().copied().unwrap_or("en");
    if let Some((ref det, prob)) = detected {
        if prob >= MIN_AUTO_LID_PROB {
            return match_candidate(candidates, det)
                .unwrap_or(det.as_str())
                .to_owned();
        }
        // Low-confidence LID (< 0.55):
        // (a) Prefer the previous successfully decoded language if still eligible.
        if let Some(prev) = last_language.and_then(|p| match_candidate(candidates, p)) {
            return prev.to_owned();
        }
        // (b) Prefer Bengali ONLY if `bn` is installed & eligible AND `bn` appeared in top LID results
        //     (code-switched Banglish signature, e.g. `en ~0.36`, `bn ~0.34`), never blindly picking `ru`/`es` over `en`!
        if det.eq_ignore_ascii_case("en") {
            if let Some(bn) = match_candidate(candidates, "bn") {
                let bn_heard = top.iter().any(|(lang, p)| {
                    lid::code_allows("bn", lang) && *p >= MIN_BANGLISH_BN_TOP_PROB
                });
                if bn_heard {
                    return bn.to_owned();
                }
            }
        }
        // (c) Retain the detected eligible language (e.g. `en-ru-uk` @ 0.54 -> `"en"`, NOT `"ru"`!).
        if let Some(matched) = match_candidate(candidates, det) {
            return matched.to_owned();
        }
    }
    if let Some(prev) = last_language.and_then(|p| match_candidate(candidates, p)) {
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
                let (detected, top) = self
                    .lid
                    .as_ref()
                    .map(|m| m.detect_with_top(audio, &candidates, 3, lid::Mode::Fast))
                    .unwrap_or((None, Vec::new()));
                select_auto_language(&candidates, self.last_language.as_deref(), detected, &top)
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
            tr.set_context_phrases(
                &phrases.iter().map(String::as_str).collect::<Vec<_>>(),
                DEFAULT_CONTEXT_SCORE,
            );
        }
        collect_and_commit(
            &mut self.last_language,
            self.closed,
            language,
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
        )
    }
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
    let mut append = |word: tinyasr::Word| {
        if !text.is_empty() && !word.join && !text.ends_with('\n') && !word.text.starts_with('\n') {
            text.push(' ');
        }
        text.push_str(&word.text);
    };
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
