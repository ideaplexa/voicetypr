//! Front-door audio language detection for stop-path routing.
//!
//! Uses the same tinylid detector, declared-language candidates, Silero VAD
//! and shared `PauseSplitter` rules as the live/stop TinyASR path. The engine
//! lock is held only to borrow the detector; detection runs outside it and
//! never takes the `EnginePriority` turn.

use std::path::Path;

use crate::recognition::audio_routing::DetectedStretch;

use super::{engine, splitter};

/// Splits `audio` at pauses of at least 0.4 s and assigns each stretch a
/// language with the shared 1.0 s / 95% relative-share rule.
pub(crate) fn detect_stretches(
    dir: &Path,
    audio: &[f32],
    spoken_languages: &[String],
) -> Result<Option<Vec<DetectedStretch>>, &'static str> {
    if audio.is_empty() {
        return Ok(None);
    }
    let detector = engine::lock().detector(dir, spoken_languages)?;
    if let Some(only) = detector.only() {
        return Ok(Some(vec![DetectedStretch {
            start: 0,
            end: audio.len(),
            speech: audio.len(),
            language: only.to_owned(),
        }]));
    }
    let initial = detector.choose(audio);
    if let Some(vad) = detector.vad() {
        let stretches = splitter::split(Box::new(splitter::Silero::new(vad)), audio);
        if !stretches.is_empty() {
            let languages = splitter::stretch_languages(&stretches, &initial, |stretch| {
                detector.top(&audio[stretch.start..stretch.end])
            });
            return Ok(Some(
                stretches
                    .into_iter()
                    .zip(languages)
                    .map(|(stretch, language)| DetectedStretch {
                        start: stretch.start,
                        end: stretch.end,
                        speech: stretch.speech,
                        language,
                    })
                    .collect(),
            ));
        }
    }
    Ok(Some(vec![DetectedStretch {
        start: 0,
        end: audio.len(),
        speech: audio.len(),
        language: initial,
    }]))
}
