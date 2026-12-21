use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use super::super::own_v3::BiasList;
use super::super::{chunking, unknown_token};
use super::{Admitted, Model, Output, Slot};

impl<M: Model> Slot<M> {
    #[cfg(test)]
    pub async fn transcribe(
        &self,
        samples: Vec<f32>,
        cancel: Arc<AtomicBool>,
    ) -> Result<Output, String> {
        let core = Arc::clone(&self.core);
        let Admitted { take, generation } = self.admit_loaded(None, &cancel)?;
        let clock = crate::transcription::engine_clock::current();
        tokio::task::spawn_blocking(move || {
            let _take = take;
            let cancelled = || {
                cancel.load(Ordering::SeqCst)
                    || core.shutdown_started.load(Ordering::SeqCst)
                    || core.cancel_worker.load(Ordering::SeqCst)
                    || !core.admitting.load(Ordering::SeqCst)
                    || core.generation.load(Ordering::SeqCst) != generation
            };
            let mut state = lock_for_transcription(&core.state, clock.as_ref(), cancelled)?;
            if cancelled() {
                return Err("Transcription cancelled".into());
            }
            let model = state.model.as_mut().ok_or("Parakeet model is not loaded")?;
            let mut text = Vec::new();
            let mut words = Vec::new();
            for chunk in chunking::split(&samples) {
                if cancelled() {
                    return Err("Transcription cancelled".into());
                }
                let result = model
                    .transcribe_chunk_with_cancel(&samples[chunk.start..chunk.end], &cancelled);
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
        let core = Arc::clone(&self.core);
        let Admitted { take, generation } = admitted;
        let clock = crate::transcription::engine_clock::current();
        tokio::task::spawn_blocking(move || {
            let _take = take;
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
            let cancelled = || {
                cancel.load(Ordering::SeqCst)
                    || core.shutdown_started.load(Ordering::SeqCst)
                    || core.cancel_worker.load(Ordering::SeqCst)
                    || !core.admitting.load(Ordering::SeqCst)
                    || core.generation.load(Ordering::SeqCst) != generation
            };
            let mut state = lock_for_transcription(&core.state, clock.as_ref(), cancelled)?;
            if cancelled() {
                return Err("Transcription cancelled".into());
            }
            let model = state.model.as_mut().ok_or("Parakeet model is not loaded")?;
            model.use_vocabulary(vocabulary.as_deref());
            let mut text = Vec::new();
            let mut words = Vec::new();
            let mut sample_count = 0usize;
            let mut window_start = 0usize;
            let mut window = Vec::with_capacity(45 * chunking::SAMPLE_RATE);
            let mut samples = reader.samples::<i16>();
            let mut transcribe_chunk = |chunk: chunking::Chunk,
                                        window: &[f32],
                                        window_start: usize|
             -> Result<(), String> {
                if cancelled() {
                    return Err("Transcription cancelled".into());
                }
                let result = model
                    .transcribe_chunk_with_cancel(&window[chunk.start..chunk.end], &cancelled)?;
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
                for _ in 0..15 * chunking::SAMPLE_RATE {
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
                if window.len() > 30 * chunking::SAMPLE_RATE {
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
                describe(model),
            ))
        })
        .await
        .map_err(|_| "Parakeet worker stopped unexpectedly".to_string())?
    }
}

/// Takes the model for one transcription. Waiting while another
/// transcription holds it pauses the request's engine clock and gives up on
/// cancel.
fn lock_for_transcription<'a, S>(
    state: &'a Mutex<S>,
    clock: Option<&crate::transcription::engine_clock::EngineClock>,
    cancelled: impl Fn() -> bool,
) -> Result<MutexGuard<'a, S>, String> {
    crate::transcription::engine_clock::queue_blocking(clock, || loop {
        match state.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(error)) => return Ok(error.into_inner()),
            Err(TryLockError::WouldBlock) => {
                if cancelled() {
                    return Err("Transcription cancelled".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    })
}
