//! Serialized model ownership shared by the Windows adapter and platform-neutral tests.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

use tokio::sync::Mutex as AsyncMutex;

use super::own_v3::BiasList;
use super::{chunking, unknown_token};

#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: f32,
    pub end: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Output {
    pub text: String,
    pub words: Vec<Word>,
}

pub trait Model: Send + 'static {
    fn transcribe_chunk(&mut self, samples: &[f32]) -> Result<Output, String>;

    /// The vocabulary for every chunk of the next take; `None` decodes plain.
    /// Runtimes that cannot bias ignore it.
    fn use_vocabulary(&mut self, _list: Option<&BiasList>) {}

    fn transcribe_chunk_with_cancel(
        &mut self,
        samples: &[f32],
        _cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Output, String> {
        self.transcribe_chunk(samples)
    }
}

type Factory<M> = dyn Fn(&Path, &dyn Fn() -> bool) -> Result<M, String> + Send + Sync;

struct State<M> {
    directory: Option<PathBuf>,
    model: Option<M>,
}

struct Core<M> {
    state: Mutex<State<M>>,
    current_directory: Mutex<Option<PathBuf>>,
    lifecycle: AsyncMutex<()>,
    generation: AtomicU64,
    unload_epoch: AtomicU64,
    shutdown_started: AtomicBool,
    admitting: AtomicBool,
    cancel_worker: AtomicBool,
    takes: Mutex<usize>,
    factory: Arc<Factory<M>>,
}

/// One admitted transcription, counted until its worker finishes.
struct Take<M> {
    core: Arc<Core<M>>,
}

/// Admission for one transcription on the loaded model. A publish of that
/// model waits until every admitted take has finished.
pub struct Admitted<M> {
    take: Take<M>,
    generation: u64,
}

impl<M> Drop for Take<M> {
    fn drop(&mut self) {
        *self
            .core
            .takes
            .lock()
            .unwrap_or_else(|error| error.into_inner()) -= 1;
    }
}

pub struct Slot<M> {
    core: Arc<Core<M>>,
}

impl<M: Model> Slot<M> {
    #[cfg(test)]
    pub fn new(factory: impl Fn(&Path) -> Result<M, String> + Send + Sync + 'static) -> Self {
        Self::with_cancellable_factory(move |directory, _| factory(directory))
    }

    pub fn with_cancellable_factory(
        factory: impl Fn(&Path, &dyn Fn() -> bool) -> Result<M, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            core: Arc::new(Core {
                state: Mutex::new(State {
                    directory: None,
                    model: None,
                }),
                current_directory: Mutex::new(None),
                lifecycle: AsyncMutex::new(()),
                generation: AtomicU64::new(0),
                unload_epoch: AtomicU64::new(0),
                shutdown_started: AtomicBool::new(false),
                admitting: AtomicBool::new(false),
                cancel_worker: AtomicBool::new(false),
                takes: Mutex::new(0),
                factory: Arc::new(factory),
            }),
        }
    }

    pub fn ensure_not_shutdown(&self) -> Result<(), String> {
        if self.core.shutdown_started.load(Ordering::SeqCst) {
            Err("Parakeet is shutting down".into())
        } else {
            Ok(())
        }
    }

    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub fn is_loaded(&self, directory: &Path) -> bool {
        self.core.admitting.load(Ordering::SeqCst)
            && self
                .core
                .current_directory
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_deref()
                == Some(directory)
    }

    /// Where the model that admits takes was loaded from; `None` when empty.
    pub fn loaded_directory(&self) -> Option<PathBuf> {
        if !self.core.admitting.load(Ordering::SeqCst) {
            return None;
        }
        self.core
            .current_directory
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Admits one transcription on the model loaded from `directory`. Call
    /// with the load gate held, right after loading, so a publish of the model
    /// cannot slip in between and the take is counted before the gate is free.
    pub fn admit(&self, directory: &Path, cancel: &AtomicBool) -> Result<Admitted<M>, String> {
        self.admit_loaded(Some(directory), cancel)
    }

    /// Admission and `unload_if_holding` closing it share the `takes` lock.
    fn admit_loaded(
        &self,
        directory: Option<&Path>,
        cancel: &AtomicBool,
    ) -> Result<Admitted<M>, String> {
        let mut takes = self
            .core
            .takes
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // Read before the checks: a load that moves the generation after
        // them makes this take's worker stop instead of using the new model.
        let generation = self.core.generation.load(Ordering::SeqCst);
        if self.core.shutdown_started.load(Ordering::SeqCst)
            || !self.core.admitting.load(Ordering::SeqCst)
            || cancel.load(Ordering::SeqCst)
        {
            return Err("Transcription cancelled".into());
        }
        if directory.is_some_and(|directory| {
            self.core
                .current_directory
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .as_deref()
                != Some(directory)
        }) {
            return Err("Parakeet model is not loaded".into());
        }
        *takes += 1;
        Ok(Admitted {
            take: Take {
                core: Arc::clone(&self.core),
            },
            generation,
        })
    }

    pub async fn load(&self, directory: PathBuf, cancel: Arc<AtomicBool>) -> Result<(), String> {
        let unload_epoch = self.core.unload_epoch.load(Ordering::SeqCst);
        let _lifecycle = self.core.lifecycle.lock().await;
        self.ensure_not_shutdown()?;
        if cancel.load(Ordering::SeqCst)
            || self.core.unload_epoch.load(Ordering::SeqCst) != unload_epoch
        {
            return Err("Transcription cancelled".into());
        }
        // A different load supersedes any active worker. A same-directory load
        // waits behind it and reuses the model.
        let same_directory = self
            .core
            .current_directory
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            == Some(&directory);
        if same_directory && self.core.admitting.load(Ordering::SeqCst) {
            return if cancel.load(Ordering::SeqCst) {
                Err("Transcription cancelled".into())
            } else {
                Ok(())
            };
        }
        if !same_directory {
            self.core.admitting.store(false, Ordering::SeqCst);
            self.core.cancel_worker.store(true, Ordering::SeqCst);
        }
        let generation = self.core.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.core.admitting.store(true, Ordering::SeqCst);
        self.core.cancel_worker.store(false, Ordering::SeqCst);
        let core = Arc::clone(&self.core);
        tokio::task::spawn_blocking(move || {
            let mut state = core.state.lock().unwrap_or_else(|error| error.into_inner());
            if cancel.load(Ordering::SeqCst)
                || core.shutdown_started.load(Ordering::SeqCst)
                || !core.admitting.load(Ordering::SeqCst)
                || core.generation.load(Ordering::SeqCst) != generation
                || core.unload_epoch.load(Ordering::SeqCst) != unload_epoch
            {
                return Err("Transcription cancelled".into());
            }
            if state.directory.as_ref() == Some(&directory) && state.model.is_some() {
                return Ok(());
            }
            state.model = None;
            state.directory = None;
            *core
                .current_directory
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = None;
            let cancelled = || {
                cancel.load(Ordering::SeqCst)
                    || core.shutdown_started.load(Ordering::SeqCst)
                    || !core.admitting.load(Ordering::SeqCst)
                    || core.generation.load(Ordering::SeqCst) != generation
                    || core.unload_epoch.load(Ordering::SeqCst) != unload_epoch
            };
            let model = (core.factory)(&directory, &cancelled)?;
            if cancelled() {
                return Err("Transcription cancelled".into());
            }
            *core
                .current_directory
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(directory.clone());
            state.directory = Some(directory);
            state.model = Some(model);
            Ok(())
        })
        .await
        .map_err(|_| "Parakeet worker stopped unexpectedly".to_string())?
    }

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
    async fn transcribe_wav(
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

    /// Permanently close admission before draining native ownership.
    /// Unlike model-switch unload, no later load may reopen this slot.
    pub async fn shutdown(&self) {
        self.core.shutdown_started.store(true, Ordering::SeqCst);
        self.unload().await;
    }

    /// Unloads only the model from this directory, so replacing or removing one
    /// model never cancels a take running on another, and lets the takes
    /// admitted on this one finish before it closes admission. Call with the
    /// load gate held, so no load or admission can start meanwhile. Gives up
    /// without unloading if `cancel` is set while it waits.
    pub async fn unload_if_holding(&self, directory: &Path, cancel: &AtomicBool) {
        let holding = self
            .core
            .current_directory
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_deref()
            == Some(directory);
        if !holding {
            return;
        }
        loop {
            {
                let takes = self
                    .core
                    .takes
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if *takes == 0 {
                    self.begin_unload();
                    break;
                }
            }
            if cancel.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        self.finish_unload().await;
    }

    pub async fn unload(&self) {
        self.begin_unload();
        self.finish_unload().await;
    }

    async fn finish_unload(&self) {
        let _lifecycle = self.core.lifecycle.lock().await;
        let core = Arc::clone(&self.core);
        let _ = tokio::task::spawn_blocking(move || Self::clear_state(&core)).await;
    }

    /// Call only from a blocking thread, never from an async task.
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    pub fn unload_blocking(&self) {
        self.begin_unload();
        let _lifecycle = self.core.lifecycle.blocking_lock();
        Self::clear_state(&self.core);
    }

    fn begin_unload(&self) {
        // Signal before waiting for the lifecycle gate or model mutex: a worker
        // already in ORT observes cancellation at its next chunk boundary.
        self.core.admitting.store(false, Ordering::SeqCst);
        self.core.cancel_worker.store(true, Ordering::SeqCst);
        self.core.generation.fetch_add(1, Ordering::SeqCst);
        self.core.unload_epoch.fetch_add(1, Ordering::SeqCst);
    }

    fn clear_state(core: &Core<M>) {
        // A loader may have crossed its initial epoch check just before unload
        // closed admission. Reassert closure after owning the lifecycle gate.
        core.admitting.store(false, Ordering::SeqCst);
        core.cancel_worker.store(true, Ordering::SeqCst);
        let mut state = core.state.lock().unwrap_or_else(|error| error.into_inner());
        state.model = None;
        state.directory = None;
        *core
            .current_directory
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parakeet::onnx::chunking::SAMPLE_RATE;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct Fake {
        calls: Arc<AtomicUsize>,
        active: Arc<AtomicBool>,
        delay: Duration,
    }
    impl Model for Fake {
        fn transcribe_chunk(&mut self, samples: &[f32]) -> Result<Output, String> {
            assert!(
                !self.active.swap(true, Ordering::SeqCst),
                "workers overlapped"
            );
            assert!(samples.len() <= 30 * SAMPLE_RATE);
            self.calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.delay);
            self.active.store(false, Ordering::SeqCst);
            Ok(Output {
                text: "word".into(),
                words: vec![Word {
                    text: "word".into(),
                    start: 0.0,
                    end: samples.len() as f32 / SAMPLE_RATE as f32,
                }],
            })
        }
    }
    fn slot(loads: Arc<AtomicUsize>, calls: Arc<AtomicUsize>, delay: Duration) -> Slot<Fake> {
        Slot::new(move |_| {
            loads.fetch_add(1, Ordering::SeqCst);
            Ok(Fake {
                calls: Arc::clone(&calls),
                active: Arc::new(AtomicBool::new(false)),
                delay,
            })
        })
    }
    fn token() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }
    fn admit(slot: &Slot<Fake>) -> Admitted<Fake> {
        slot.admit(Path::new("model"), &token()).unwrap()
    }

    fn wav_file_with_gap(seconds: usize, gap: std::ops::Range<usize>) -> tempfile::NamedTempFile {
        let file = tempfile::NamedTempFile::new().unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: SAMPLE_RATE as u32,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(file.path(), spec).unwrap();
        for sample in 0..seconds * SAMPLE_RATE {
            writer
                .write_sample(if gap.contains(&sample) { 0i16 } else { 100i16 })
                .unwrap();
        }
        writer.finalize().unwrap();
        file
    }

    fn wav_file(seconds: usize) -> tempfile::NamedTempFile {
        wav_file_with_gap(seconds, 0..0)
    }

    fn assert_contiguous(words: &[Word], duration: f32) {
        assert_eq!(words.first().map(|word| word.start), Some(0.0));
        assert!(words
            .windows(2)
            .all(|pair| (pair[0].end - pair[1].start).abs() < 0.001));
        assert!((words.last().unwrap().end - duration).abs() < 0.001);
    }

    struct Recording {
        biased: bool,
        prepared: Arc<Mutex<Vec<bool>>>,
    }
    impl Model for Recording {
        fn transcribe_chunk(&mut self, _samples: &[f32]) -> Result<Output, String> {
            Ok(Output {
                text: if self.biased { "biased" } else { "plain" }.into(),
                words: Vec::new(),
            })
        }

        fn use_vocabulary(&mut self, list: Option<&BiasList>) {
            self.biased = list.is_some();
            self.prepared.lock().unwrap().push(self.biased);
        }
    }

    #[tokio::test]
    async fn take_vocabulary_reaches_every_chunk_and_resets() {
        let prepared = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&prepared);
        let slot = Slot::new(move |_| {
            Ok(Recording {
                biased: false,
                prepared: Arc::clone(&recorded),
            })
        });
        slot.load("model".into(), token()).await.unwrap();
        let list = BiasList::for_take(
            true,
            super::super::own_v3::Pilot::TryOwn,
            Some("en"),
            &[crate::parakeet::messages::ParakeetVocabularyTerm {
                text: "Voicetypr".into(),
                aliases: Vec::new(),
            }],
        )
        .map(Arc::new);
        assert!(list.is_some());
        let file = wav_file(31);
        let mut texts = Vec::new();
        for vocabulary in [None, list, None] {
            let admitted = slot.admit(Path::new("model"), &token()).unwrap();
            let (output, _, ()) = slot
                .transcribe_wav_described(admitted, file.path().into(), token(), vocabulary, |_| ())
                .await
                .unwrap();
            texts.push(output.text);
        }
        assert_eq!(texts, ["plain plain", "biased biased", "plain plain"]);
        assert_eq!(*prepared.lock().unwrap(), [false, true, false]);
    }

    #[tokio::test]
    async fn wav_worker_uses_bounded_windows_and_offsets() {
        let calls = Arc::new(AtomicUsize::new(0));
        let slot = slot(
            Arc::new(AtomicUsize::new(0)),
            Arc::clone(&calls),
            Duration::ZERO,
        );
        slot.load("model".into(), token()).await.unwrap();
        let file = wav_file(31);
        let (output, duration) = slot
            .transcribe_wav(admit(&slot), file.path().into(), token())
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(duration, 31.0);
        assert_eq!(
            output
                .words
                .iter()
                .map(|word| word.start)
                .collect::<Vec<_>>(),
            vec![0.0, 15.0]
        );
        assert_contiguous(&output.words, duration);
    }

    #[tokio::test]
    async fn wav_worker_cuts_in_quiet_gap_and_transcribes_remainder() {
        let calls = Arc::new(AtomicUsize::new(0));
        let slot = slot(
            Arc::new(AtomicUsize::new(0)),
            Arc::clone(&calls),
            Duration::ZERO,
        );
        slot.load("model".into(), token()).await.unwrap();
        let file = wav_file_with_gap(40, 18 * SAMPLE_RATE..20 * SAMPLE_RATE);
        let (output, duration) = slot
            .transcribe_wav(admit(&slot), file.path().into(), token())
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(duration, 40.0);
        assert!(output.words[0].end > 18.0 && output.words[0].end < 20.0);
        assert_contiguous(&output.words, duration);
    }

    #[tokio::test]
    async fn wav_worker_continuous_fallback_and_short_eof() {
        let calls = Arc::new(AtomicUsize::new(0));
        let slot = slot(
            Arc::new(AtomicUsize::new(0)),
            Arc::clone(&calls),
            Duration::ZERO,
        );
        slot.load("model".into(), token()).await.unwrap();
        let file = wav_file(100);
        let (output, duration) = slot
            .transcribe_wav(admit(&slot), file.path().into(), token())
            .await
            .unwrap();
        assert_eq!(duration, 100.0);
        assert_eq!(calls.load(Ordering::SeqCst), 6);
        assert_eq!(output.words[0].end, 15.0);
        assert_contiguous(&output.words, duration);

        let file = wav_file(7);
        let (output, duration) = slot
            .transcribe_wav(admit(&slot), file.path().into(), token())
            .await
            .unwrap();
        assert_eq!(duration, 7.0);
        assert_eq!(output.words.len(), 1);
        assert_contiguous(&output.words, duration);
    }

    #[tokio::test]
    async fn wav_worker_checks_cancellation_after_inference() {
        let calls = Arc::new(AtomicUsize::new(0));
        let slot = slot(
            Arc::new(AtomicUsize::new(0)),
            Arc::clone(&calls),
            Duration::from_millis(70),
        );
        slot.load("model".into(), token()).await.unwrap();
        let file = wav_file(31);
        let cancel = token();
        let future = slot.transcribe_wav(admit(&slot), file.path().into(), Arc::clone(&cancel));
        let cancel_task = async {
            while calls.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
            cancel.store(true, Ordering::SeqCst);
        };
        let (result, ()) = tokio::join!(future, cancel_task);
        assert_eq!(result.unwrap_err(), "Transcription cancelled");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn idempotent_load_and_serialized_workers() {
        let loads = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let slot = slot(
            Arc::clone(&loads),
            Arc::clone(&calls),
            Duration::from_millis(5),
        );
        slot.load("model".into(), token()).await.unwrap();
        slot.load("model".into(), token()).await.unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        let (a, b) = tokio::join!(
            slot.transcribe(vec![0.1], token()),
            slot.transcribe(vec![0.1], token())
        );
        assert!(a.is_ok() && b.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_transcription_queued_behind_another_pauses_its_clock_and_can_be_cancelled() {
        let slot = Arc::new(slot(
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Duration::from_millis(400),
        ));
        slot.load("model".into(), token()).await.unwrap();
        let file_job = tokio::spawn({
            let slot = Arc::clone(&slot);
            async move { slot.transcribe(vec![0.1], token()).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;

        let clock = crate::transcription::engine_clock::EngineClock::new();
        let cancel = token();
        let take = tokio::spawn(clock.scope({
            let slot = Arc::clone(&slot);
            let cancel = Arc::clone(&cancel);
            async move { slot.transcribe(vec![0.1], cancel).await }
        }));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(clock.is_queued());

        cancel.store(true, Ordering::SeqCst);
        let result = tokio::time::timeout(Duration::from_millis(200), take)
            .await
            .expect("a queued take gives up on cancel without waiting for the file job")
            .unwrap();
        assert_eq!(result.unwrap_err(), "Transcription cancelled");
        assert!(!clock.is_queued());
        assert!(file_job.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn cancel_between_chunks_and_reject_late_result() {
        let slot = slot(
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Duration::from_millis(60),
        );
        slot.load("model".into(), token()).await.unwrap();
        let cancel = token();
        let future = slot.transcribe(vec![0.1; 31 * SAMPLE_RATE], Arc::clone(&cancel));
        let cancel_task = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancel.store(true, Ordering::SeqCst);
        };
        let (result, ()) = tokio::join!(future, cancel_task);
        assert_eq!(result.unwrap_err(), "Transcription cancelled");
    }

    #[tokio::test]
    async fn own_v3_cancel_drops_late_generation() {
        struct Late {
            started: Option<tokio::sync::oneshot::Sender<()>>,
            saw_cancel: Arc<AtomicBool>,
        }

        impl Model for Late {
            fn transcribe_chunk(&mut self, _: &[f32]) -> Result<Output, String> {
                panic!("the owned adapter must receive the generation guard")
            }

            fn transcribe_chunk_with_cancel(
                &mut self,
                _: &[f32],
                cancelled: &(dyn Fn() -> bool + Sync),
            ) -> Result<Output, String> {
                if let Some(started) = self.started.take() {
                    started.send(()).unwrap();
                    let deadline = std::time::Instant::now() + Duration::from_secs(2);
                    while !cancelled() && std::time::Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    self.saw_cancel.store(cancelled(), Ordering::SeqCst);
                }
                Ok(Output {
                    text: "test result".into(),
                    words: vec![],
                })
            }
        }

        let (started, in_chunk) = tokio::sync::oneshot::channel();
        let started = Mutex::new(Some(started));
        let saw_cancel = token();
        let slot = Slot::new({
            let saw_cancel = Arc::clone(&saw_cancel);
            move |_| {
                Ok(Late {
                    started: started.lock().unwrap().take(),
                    saw_cancel: Arc::clone(&saw_cancel),
                })
            }
        });
        slot.load("own".into(), token()).await.unwrap();
        let take = slot.transcribe(vec![0.1; 320], token());
        let supersede = async {
            in_chunk.await.unwrap();
            slot.load("ort".into(), token()).await.unwrap();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(take, supersede)
        })
        .await
        .unwrap();
        assert!(saw_cancel.load(Ordering::SeqCst));
        assert_eq!(result.unwrap_err(), "Transcription cancelled");
        assert_eq!(
            slot.transcribe(vec![0.1; 320], token()).await.unwrap().text,
            "test result"
        );
    }

    #[tokio::test]
    async fn queued_preload_after_shutdown_never_runs_its_factory() {
        let loads = Arc::new(AtomicUsize::new(0));
        let slot = slot(
            Arc::clone(&loads),
            Arc::new(AtomicUsize::new(0)),
            Duration::ZERO,
        );
        let local_model_gate = AsyncMutex::new(());
        let whisper_worker = local_model_gate.lock().await;
        let (queued_tx, queued_rx) = tokio::sync::oneshot::channel();
        let preload = async {
            queued_tx.send(()).unwrap();
            let _gate = local_model_gate.lock().await;
            slot.load("model".into(), token()).await
        };
        let exit = async {
            queued_rx.await.unwrap();
            // Exit must not wait for the Whisper-owned local-model gate.
            slot.shutdown().await;
            drop(whisper_worker);
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(preload, exit)
        })
        .await
        .expect("shutdown must finish before releasing the queued preload");
        assert_eq!(result.unwrap_err(), "Parakeet is shutting down");
        assert_eq!(loads.load(Ordering::SeqCst), 0);

        // Neither reusable unload nor repeated shutdown can reopen admission.
        slot.unload().await;
        slot.shutdown().await;
        assert_eq!(
            slot.load("another-model".into(), token())
                .await
                .unwrap_err(),
            "Parakeet is shutting down"
        );
        assert_eq!(loads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn load_queued_on_lifecycle_cannot_reopen_after_shutdown_starts() {
        let loads = Arc::new(AtomicUsize::new(0));
        let slot = Arc::new(slot(
            Arc::clone(&loads),
            Arc::new(AtomicUsize::new(0)),
            Duration::ZERO,
        ));
        let lifecycle = slot.core.lifecycle.lock().await;
        let load = slot.load("model".into(), token());
        let exit = async {
            let closing = Arc::clone(&slot);
            let shutdown = tokio::spawn(async move { closing.shutdown().await });
            while slot.ensure_not_shutdown().is_ok() {
                tokio::task::yield_now().await;
            }
            drop(lifecycle);
            shutdown.await.unwrap();
        };
        let (result, ()) =
            tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(load, exit) })
                .await
                .expect("shutdown and the queued load must drain");
        assert_eq!(result.unwrap_err(), "Parakeet is shutting down");
        assert_eq!(loads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn ordinary_unload_still_allows_model_switching() {
        let loads = Arc::new(AtomicUsize::new(0));
        let slot = slot(
            Arc::clone(&loads),
            Arc::new(AtomicUsize::new(0)),
            Duration::ZERO,
        );
        slot.load("first-model".into(), token()).await.unwrap();
        slot.unload().await;
        slot.load("second-model".into(), token()).await.unwrap();
        assert_eq!(loads.load(Ordering::SeqCst), 2);
        assert_eq!(
            slot.transcribe(vec![0.1], token()).await.unwrap().text,
            "word"
        );
    }

    #[tokio::test]
    async fn unload_recloses_admission_after_a_loader_crosses_its_epoch_check() {
        let slot = Arc::new(slot(
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
            Duration::ZERO,
        ));
        // Pause a loader after its epoch check while it owns the lifecycle gate.
        let lifecycle = slot.core.lifecycle.lock().await;
        let unloading = Arc::clone(&slot);
        let unload = tokio::spawn(async move { unloading.unload().await });
        tokio::time::timeout(Duration::from_secs(1), async {
            while slot.core.unload_epoch.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        // Reproduce the stores the paused loader can make after begin_unload.
        slot.core.admitting.store(true, Ordering::SeqCst);
        slot.core.cancel_worker.store(false, Ordering::SeqCst);
        drop(lifecycle);
        unload.await.unwrap();
        assert!(!slot.core.admitting.load(Ordering::SeqCst));
        assert!(slot.core.cancel_worker.load(Ordering::SeqCst));
        assert_eq!(
            slot.transcribe(vec![0.1], token()).await.unwrap_err(),
            "Transcription cancelled"
        );
    }

    #[tokio::test]
    async fn replacing_another_model_leaves_the_loaded_one_running() {
        let calls = Arc::new(AtomicUsize::new(0));
        let slot = slot(
            Arc::new(AtomicUsize::new(0)),
            Arc::clone(&calls),
            Duration::from_millis(80),
        );
        slot.load("v3".into(), token()).await.unwrap();
        let take = slot.transcribe(vec![0.1], token());
        let other = async {
            while calls.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
            slot.unload_if_holding(Path::new("ultra"), &token()).await;
        };
        let (result, ()) = tokio::join!(take, other);
        assert!(result.is_ok());
        slot.unload_if_holding(Path::new("v3"), &token()).await;
        assert_eq!(
            slot.transcribe(vec![0.1], token()).await.unwrap_err(),
            "Transcription cancelled"
        );
    }

    /// Holds every chunk in inference until the test lets it go.
    struct Held {
        entered: Arc<AtomicUsize>,
        release: Arc<AtomicBool>,
    }
    impl Model for Held {
        fn transcribe_chunk(&mut self, _samples: &[f32]) -> Result<Output, String> {
            self.entered.fetch_add(1, Ordering::SeqCst);
            while !self.release.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(Output {
                text: "word".into(),
                words: Vec::new(),
            })
        }
    }
    /// Lets held workers go even when an assertion fails, so the runtime can stop.
    struct ReleaseOnDrop(Arc<AtomicBool>);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    fn held_slot() -> (Slot<Held>, Arc<AtomicUsize>, Arc<AtomicBool>) {
        let entered = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(AtomicBool::new(false));
        let (factory_entered, factory_release) = (Arc::clone(&entered), Arc::clone(&release));
        let slot = Slot::new(move |_| {
            Ok(Held {
                entered: Arc::clone(&factory_entered),
                release: Arc::clone(&factory_release),
            })
        });
        (slot, entered, release)
    }
    async fn until(condition: impl Fn() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !condition() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("condition never held");
    }

    #[tokio::test]
    async fn publishing_the_loaded_model_lets_admitted_takes_finish_first() {
        let (slot, entered, release) = held_slot();
        let _release = ReleaseOnDrop(Arc::clone(&release));
        slot.load("v3".into(), token()).await.unwrap();
        let running = slot.transcribe(vec![0.1], token());
        let queued = slot.transcribe(vec![0.1], token());
        let publish = async {
            until(|| entered.load(Ordering::SeqCst) == 1).await;
            let never = token();
            let unload = slot.unload_if_holding(Path::new("v3"), &never);
            tokio::pin!(unload);
            assert!(
                tokio::time::timeout(Duration::from_millis(100), &mut unload)
                    .await
                    .is_err(),
                "the publish must wait for the takes"
            );
            release.store(true, Ordering::SeqCst);
            tokio::time::timeout(Duration::from_secs(5), unload)
                .await
                .expect("the publish never ran");
        };
        let (running, queued, ()) = tokio::join!(running, queued, publish);
        assert_eq!(running.unwrap().text, "word");
        assert_eq!(queued.unwrap().text, "word");
        assert_eq!(
            slot.admit(Path::new("v3"), &token()).err().unwrap(),
            "Transcription cancelled"
        );
        slot.load("v3".into(), token()).await.unwrap();
        assert!(slot.admit(Path::new("v3"), &token()).is_ok());
    }

    #[tokio::test]
    async fn a_cancelled_publish_stops_waiting_and_keeps_the_model() {
        let (slot, entered, release) = held_slot();
        let _release = ReleaseOnDrop(Arc::clone(&release));
        slot.load("v3".into(), token()).await.unwrap();
        let running = slot.transcribe(vec![0.1], token());
        let publish = async {
            until(|| entered.load(Ordering::SeqCst) == 1).await;
            let cancel = token();
            let unload = slot.unload_if_holding(Path::new("v3"), &cancel);
            tokio::pin!(unload);
            assert!(tokio::time::timeout(Duration::from_millis(50), &mut unload)
                .await
                .is_err());
            cancel.store(true, Ordering::SeqCst);
            tokio::time::timeout(Duration::from_secs(5), unload)
                .await
                .expect("a cancelled publish kept waiting");
            release.store(true, Ordering::SeqCst);
        };
        let (running, ()) = tokio::join!(running, publish);
        assert_eq!(running.unwrap().text, "word");
        assert!(slot.admit(Path::new("v3"), &token()).is_ok());
    }

    #[tokio::test]
    async fn a_take_is_admitted_only_on_the_model_it_names() {
        let (slot, _, release) = held_slot();
        release.store(true, Ordering::SeqCst);
        slot.load("v3".into(), token()).await.unwrap();
        assert_eq!(
            slot.admit(Path::new("ultra"), &token()).err().unwrap(),
            "Parakeet model is not loaded"
        );
        assert!(slot.admit(Path::new("v3"), &token()).is_ok());
    }

    #[tokio::test]
    async fn unload_supersedes_in_flight_load() {
        let started = Arc::new(AtomicBool::new(false));
        let started_for_factory = Arc::clone(&started);
        let slot = Slot::new(move |_| {
            started_for_factory.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(80));
            Ok(Fake {
                calls: Arc::new(AtomicUsize::new(0)),
                active: Arc::new(AtomicBool::new(false)),
                delay: Duration::ZERO,
            })
        });
        let load = slot.load("model".into(), token());
        let unload = async {
            while !started.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
            slot.unload().await;
        };
        let (result, ()) = tokio::join!(load, unload);
        assert_eq!(result.unwrap_err(), "Transcription cancelled");
        assert_eq!(
            slot.transcribe(vec![0.1], token()).await.unwrap_err(),
            "Transcription cancelled"
        );
    }

    #[tokio::test]
    async fn unload_waits_for_worker_and_discards_its_result() {
        let calls = Arc::new(AtomicUsize::new(0));
        let slot = slot(
            Arc::new(AtomicUsize::new(0)),
            Arc::clone(&calls),
            Duration::from_millis(80),
        );
        slot.load("model".into(), token()).await.unwrap();
        let future = slot.transcribe(vec![0.1], token());
        let unload = async {
            while calls.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
            slot.unload().await;
        };
        let (result, ()) = tokio::join!(future, unload);
        assert_eq!(result.unwrap_err(), "Transcription cancelled");
        assert_eq!(
            slot.transcribe(vec![0.1], token()).await.unwrap_err(),
            "Transcription cancelled"
        );
    }
}
