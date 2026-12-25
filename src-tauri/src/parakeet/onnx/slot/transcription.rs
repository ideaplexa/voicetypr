use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::super::own_v3::BiasList;
use super::super::unknown_token;
use crate::transcription::engine_clock;
use voicetypr_speech::chunking::{self, FALLBACK_SAMPLES, MAX_SAMPLES};
use voicetypr_speech::engine::LocalEngineModel;

use super::lifecycle::message;
use super::{Admitted, Model, Output, Slot};

impl<M: Model> Slot<M> {
    #[cfg(test)]
    pub async fn transcribe(
        &self,
        samples: Vec<f32>,
        cancel: Arc<AtomicBool>,
    ) -> Result<Output, String> {
        let admitted = self.engine.admit_current(&cancel).map_err(message)?;
        let clock = engine_clock::current();
        tokio::task::spawn_blocking(move || {
            let cancelled = || admitted.is_cancelled(&cancel);
            // Waiting for another transcription pauses the request's engine clock.
            let mut model = engine_clock::queue_blocking(clock.as_ref(), || admitted.lock(&cancel))
                .map_err(message)?;
            let mut text = Vec::new();
            let mut words = Vec::new();
            for chunk in chunking::split(&samples) {
                if cancelled() {
                    return Err("Transcription cancelled".into());
                }
                let result = model.decode(&samples[chunk.start..chunk.end], &cancelled);
                // Also reject the last chunk if cancellation arrived during inference.
                if cancelled() {
                    return Err("Transcription cancelled".into());
                }
                let result = unknown_token::without_unknown_tokens(result?);
                if !result.text.is_empty() {
                    text.push(result.text);
                }
                let offset = chunk.timestamp_offset_seconds();
                words.extend(result.words.into_iter().map(|mut word| {
                    word.start += offset;
                    word.end += offset;
                    word
                }));
            }
            if cancelled() {
                return Err("Transcription cancelled".into());
            }
            Ok(Output {
                text: text.join(" "),
                words,
            })
        })
        .await
        .map_err(|_| "Parakeet worker stopped unexpectedly".to_string())?
    }

    /// Stream normalized PCM into the same blocking worker that owns the model.
    /// Read 15 seconds at a time, retaining up to 30 seconds of lookahead for
    /// quiet-gap boundaries before falling back to a 15-second cut.
    #[cfg_attr(
        not(all(target_os = "windows", target_arch = "x86_64")),
        allow(dead_code)
    )]
    #[cfg(test)]
    pub(super) async fn transcribe_wav(
        &self,
        admitted: Admitted<M>,
        path: PathBuf,
        cancel: Arc<AtomicBool>,
    ) -> Result<(Output, f32), String> {
        self.transcribe_wav_described(admitted, path, cancel, None, |_| ())
            .await
            .map(|(output, duration, ())| (output, duration))
    }

    pub async fn transcribe_wav_described<T: Send + 'static>(
        &self,
        admitted: Admitted<M>,
        path: PathBuf,
        cancel: Arc<AtomicBool>,
        vocabulary: Option<Arc<BiasList>>,
        describe: impl FnOnce(&M) -> T + Send + 'static,
    ) -> Result<(Output, f32, T), String> {
        let clock = engine_clock::current();
        tokio::task::spawn_blocking(move || {
            let mut reader = hound::WavReader::open(path)
                .map_err(|_| "Cannot read the audio file for Parakeet transcription".to_string())?;
            let spec = reader.spec();
            if spec.channels != 1
                || spec.sample_rate != 16_000
                || spec.bits_per_sample != 16
                || spec.sample_format != hound::SampleFormat::Int
            {
                return Err("Parakeet requires normalized 16 kHz mono audio".into());
            }
            let cancelled = || admitted.is_cancelled(&cancel);
            // Waiting for another transcription pauses the request's engine clock.
            let mut model = engine_clock::queue_blocking(clock.as_ref(), || admitted.lock(&cancel))
                .map_err(message)?;
            model.0.use_vocabulary(vocabulary.as_deref());
            let mut text = Vec::new();
            let mut words = Vec::new();
            let mut sample_count = 0usize;
            let mut window_start = 0usize;
            let mut window = Vec::with_capacity(MAX_SAMPLES + FALLBACK_SAMPLES);
            let mut samples = reader.samples::<i16>();
            let mut transcribe_chunk = |chunk: chunking::Chunk,
                                        window: &[f32],
                                        window_start: usize|
             -> Result<(), String> {
                if cancelled() {
                    return Err("Transcription cancelled".into());
                }
                let result = model.decode(&window[chunk.start..chunk.end], &cancelled)?;
                let result = unknown_token::without_unknown_tokens(result);
                if cancelled() {
                    return Err("Transcription cancelled".into());
                }
                if !result.text.is_empty() {
                    text.push(result.text);
                }
                let offset = (window_start + chunk.start) as f32 / chunking::SAMPLE_RATE as f32;
                words.extend(result.words.into_iter().map(|mut word| {
                    word.start += offset;
                    word.end += offset;
                    word
                }));
                Ok(())
            };
            loop {
                if cancelled() {
                    return Err("Transcription cancelled".into());
                }
                let mut read_count = 0usize;
                for _ in 0..FALLBACK_SAMPLES {
                    if read_count.is_multiple_of(chunking::SAMPLE_RATE / 10) && cancelled() {
                        return Err("Transcription cancelled".into());
                    }
                    match samples.next() {
                        Some(Ok(value)) => {
                            window.push(value as f32 / 32768.0);
                            read_count += 1;
                        }
                        Some(Err(_)) => {
                            return Err(
                                "Cannot read the audio file for Parakeet transcription".into()
                            )
                        }
                        None => break,
                    }
                }
                sample_count += read_count;
                if read_count == 0 {
                    break;
                }
                if cancelled() {
                    return Err("Transcription cancelled".into());
                }
                if window.len() > MAX_SAMPLES {
                    let chunks = chunking::split(&window);
                    let remainder_start = chunks.last().expect("nonempty window").start;
                    for chunk in chunks.iter().take(chunks.len() - 1) {
                        transcribe_chunk(*chunk, &window, window_start)?;
                    }
                    window.drain(..remainder_start);
                    window_start += remainder_start;
                }
            }
            for chunk in chunking::split(&window) {
                transcribe_chunk(chunk, &window, window_start)?;
            }
            if cancelled() {
                return Err("Transcription cancelled".into());
            }
            Ok((
                Output {
                    text: text.join(" "),
                    words,
                },
                sample_count as f32 / chunking::SAMPLE_RATE as f32,
                describe(&model.0),
            ))
        })
        .await
        .map_err(|_| "Parakeet worker stopped unexpectedly".to_string())?
    }
}
