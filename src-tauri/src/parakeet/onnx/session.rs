//! Windows x64 CPU adapter. The slot owns the only TDT model and blocking worker.
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use parakeet_rs::{ExecutionConfig, ExecutionProvider, ParakeetTDT, TimestampMode, Transcriber};

use super::own_v3::{self, BiasList, BiasReport, FallbackLatch, Outcome, OwnModel, Placement};
use super::resident;
use super::slot::{Admitted, Model, Output, Slot, Word};

struct TdtModel {
    model: ParakeetTDT,
    long_encoder: Option<Arc<ort::session::RunOptions>>,
    threads: usize,
}

impl Model for TdtModel {
    fn transcribe_chunk(&mut self, samples: &[f32]) -> Result<Output, String> {
        let result = self
            .model
            .transcribe_samples(samples.to_vec(), 16_000, 1, Some(TimestampMode::Words))
            .map_err(|error| classify_model_error(&error.to_string()))?;
        Ok(Output {
            text: result.text,
            words: result
                .tokens
                .into_iter()
                .map(|token| Word {
                    text: token.text,
                    start: token.start,
                    end: token.end,
                })
                .collect(),
        })
    }

    /// ORT cannot poll a flag inside a run, so a cancel terminates the run
    /// through its RunOptions; a terminated run reports a cancel, not a model fault.
    fn transcribe_chunk_with_cancel(
        &mut self,
        samples: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Output, String> {
        let options = self.model.run_options();
        let long = self.long_encoder.clone();
        if let Some(long) = &long {
            long.unterminate()
                .map_err(|_| "Could not reset the encoder".to_string())?;
        }
        options
            .unterminate()
            .map_err(|_| "Could not reset the ONNX Runtime run options".to_string())?;
        let result = super::terminate::run_terminable(
            cancelled,
            || {
                let _ = options.terminate();
                if let Some(long) = &long {
                    let _ = long.terminate();
                }
            },
            || self.transcribe_chunk(samples),
        );
        match result {
            Err(_) if cancelled() => Err("Transcription cancelled".into()),
            result => result,
        }
    }
}

fn classify_model_error(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("alloc")
        || lower.contains("out of memory")
        || lower.contains("not enough memory")
    {
        "Parakeet needs more available memory. Close other apps and try again.".into()
    } else if lower.contains("illegal instruction")
        || lower.contains("unsupported")
        || lower.contains("cpu instruction")
    {
        "This CPU cannot run the Parakeet ONNX model.".into()
    } else if lower.contains("no such file")
        || lower.contains("not found")
        || lower.contains("missing")
    {
        "Parakeet model files are missing. Download the model again.".into()
    } else {
        "Parakeet model files may be corrupt. Delete and download the model again.".into()
    }
}

fn build_model(directory: &Path) -> Result<TdtModel, String> {
    crate::onnx_runtime::require_cpu().map_err(str::to_owned)?;
    for filename in [
        "encoder-model.int8.onnx",
        "decoder_joint-model.int8.onnx",
        "vocab.txt",
    ] {
        if !directory.join(filename).is_file() {
            return Err("Parakeet model files are missing. Download the model again.".into());
        }
    }
    super::runtime::initialize().map_err(str::to_owned)?;
    let threads = super::threads::for_new_session();
    let config = ExecutionConfig::new()
        .with_execution_provider(ExecutionProvider::Cpu)
        .with_intra_threads(threads)
        .with_inter_threads(1);
    // Session-local arenas release weights on unload. Only long encoder
    // runs ask ORT to return unused blocks between takes.
    let mut model = ParakeetTDT::from_pretrained(directory, Some(config))
        .map_err(|error| classify_model_error(&error.to_string()))?;
    let long_encoder = ort::session::RunOptions::new()
        .ok()
        .and_then(|mut options| {
            options
                .set("memory.enable_memory_arena_shrinkage", "cpu:0")
                .ok()?;
            Some(Arc::new(options))
        });
    if let Some(options) = &long_encoder {
        model.set_long_encoder_options(Arc::clone(options));
    }
    super::threads::record(threads);
    Ok(TdtModel {
        model,
        threads,
        long_encoder,
    })
}

/// One take admitted on the loaded model; see `Slot::admit`.
pub struct Admission(Admitted<BackendModel>);

enum BackendModel {
    Ort(Box<TdtModel>),
    Own(Box<OwnModel>),
}

impl Model for BackendModel {
    fn transcribe_chunk(&mut self, samples: &[f32]) -> Result<Output, String> {
        self.transcribe_chunk_with_cancel(samples, &|| false)
    }

    fn transcribe_chunk_with_cancel(
        &mut self,
        samples: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Output, String> {
        match self {
            Self::Ort(model) => model.transcribe_chunk_with_cancel(samples, cancelled),
            Self::Own(model) => model.transcribe_chunk_with_cancel(samples, cancelled),
        }
    }

    fn use_vocabulary(&mut self, list: Option<&BiasList>) {
        match self {
            Self::Own(model) => model.use_vocabulary(list),
            Self::Ort(model) => match list {
                Some(list) => {
                    let settings = list.settings();
                    model.model.set_vocabulary(
                        list.words(),
                        settings.token_bonus,
                        settings.acoustic_floor,
                    );
                }
                None => model.model.set_vocabulary(&[], 0.0, 0.0),
            },
        }
    }
}

pub struct OnnxSession {
    slot: Slot<BackendModel>,
    pilot_fallback: FallbackLatch,
    restore: resident::Restore,
}

impl OnnxSession {
    pub fn new() -> Self {
        Self {
            slot: Slot::with_cancellable_factory(|directory, cancelled| {
                if directory
                    .file_name()
                    .is_some_and(|name| name == own_v3::MODEL)
                {
                    own_v3::build_model(directory, cancelled)
                        .map(Box::new)
                        .map(BackendModel::Own)
                } else {
                    build_model(directory).map(Box::new).map(BackendModel::Ort)
                }
            }),
            pilot_fallback: FallbackLatch::default(),
            restore: resident::Restore::default(),
        }
    }

    pub(crate) fn pilot_fallback(&self) -> Option<Outcome> {
        self.pilot_fallback.get()
    }

    pub(crate) fn latch_pilot_fallback(&self, reason: Outcome) {
        self.pilot_fallback.set(Some(reason));
    }

    pub(crate) fn reset_pilot_fallback(&self) {
        self.pilot_fallback.set(None);
    }

    pub fn ensure_not_shutdown(&self) -> Result<(), String> {
        self.slot.ensure_not_shutdown()
    }

    pub(crate) fn is_loaded(&self, directory: &Path) -> bool {
        self.slot.is_loaded(directory)
    }

    pub async fn load(&self, directory: PathBuf, cancel: Arc<AtomicBool>) -> Result<(), String> {
        self.slot.load(directory, cancel).await
    }

    pub fn admit(&self, directory: &Path, cancel: &AtomicBool) -> Result<Admission, String> {
        self.slot.admit(directory, cancel).map(Admission)
    }

    /// See [`crate::parakeet::live_preview::decode_on_free_engine`].
    pub(crate) fn decode_preview(
        &self,
        serves: impl Fn(&Path) -> bool,
        samples: &[f32],
        stopped: &(dyn Fn() -> bool + Sync),
    ) -> Option<Output> {
        crate::parakeet::live_preview::decode_on_free_engine(
            &crate::transcription::engine_priority::ENGINE,
            &super::LOCAL_MODEL_GATE,
            &self.slot,
            serves,
            samples,
            stopped,
        )
    }

    pub async fn transcribe_wav(
        &self,
        admission: Admission,
        path: PathBuf,
        cancel: Arc<AtomicBool>,
        vocabulary: Option<Arc<BiasList>>,
    ) -> Result<(Output, f32, (Placement, BiasReport)), String> {
        self.slot
            .transcribe_wav_described(admission.0, path, cancel, vocabulary, |model| match model {
                BackendModel::Ort(model) => (
                    Placement {
                        workers: model.threads as u32,
                        pinned: false,
                    },
                    BiasReport::default(),
                ),
                BackendModel::Own(model) => (model.placement(), model.bias_report()),
            })
            .await
    }

    /// Unloads on purpose (a switch to Whisper, a superseded preload), so
    /// nothing brings the model back after a Whisper run.
    pub async fn unload(&self) {
        self.restore.forget();
        self.slot.unload().await;
    }

    /// Delete, update and pilot install replace or remove the files, so
    /// nothing brings the model back after a Whisper run either.
    pub async fn unload_if_holding(&self, directory: &Path, cancel: &AtomicBool) {
        self.restore.forget();
        self.slot.unload_if_holding(directory, cancel).await;
    }

    /// Unloads once no admitted take is left, never cancelling one; gives up
    /// while takes remain if `stop` is set. Call with `LOCAL_MODEL_GATE` held,
    /// so none is admitted meanwhile.
    pub async fn unload_after_takes(&self, stop: &AtomicBool) {
        if let Some(directory) = self.slot.loaded_directory() {
            self.unload_if_holding(&directory, stop).await;
        }
    }

    pub async fn shutdown(&self) {
        self.restore.forget();
        self.slot.shutdown().await;
    }

    pub(crate) fn holds_model(&self) -> bool {
        self.slot.loaded_directory().is_some()
    }

    /// Whether a Whisper run unloaded the model and it should come back.
    pub(crate) fn restore(&self) -> &resident::Restore {
        &self.restore
    }

    /// See [`resident::make_room`].
    pub(crate) async fn make_room_for_whisper(
        &self,
        run: resident::WhisperRun,
        available_bytes: Option<u64>,
        parakeet_selected: bool,
    ) -> bool {
        resident::make_room(
            &self.slot,
            &self.restore,
            run,
            available_bytes,
            parakeet_selected,
        )
        .await
    }

    /// [`Self::make_room_for_whisper`] for a blocking thread, never an async task.
    pub(crate) fn make_room_for_whisper_blocking(
        &self,
        run: resident::WhisperRun,
        available_bytes: Option<u64>,
        parakeet_selected: bool,
    ) -> bool {
        let unload = resident::must_unload(&self.slot, run, available_bytes);
        if unload {
            self.slot.unload_blocking();
        }
        self.restore
            .after_run(unload, !self.holds_model(), parakeet_selected)
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn unloading_on_purpose_forgets_the_reload_after_whisper() {
        let session = super::OnnxSession::new();
        assert!(session.restore().after_run(true, true, true));
        // unload_onnx and a switch to Whisper unload through here.
        session.unload().await;
        assert!(!session.restore().after_run(false, true, true));
    }

    #[tokio::test]
    async fn replacing_or_removing_the_files_forgets_the_reload_after_whisper() {
        let session = super::OnnxSession::new();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        assert!(session.restore().after_run(true, true, true));
        // delete_model, an update and a pilot install unload through here.
        session
            .unload_if_holding(std::path::Path::new("parakeet-tdt-0.6b-v3"), &cancel)
            .await;
        assert!(!session.restore().after_run(false, true, true));

        assert!(session.restore().after_run(true, true, true));
        session.shutdown().await;
        assert!(!session.restore().after_run(false, true, true));
    }

    #[test]
    fn unsupported_cpu_never_enters_model_initialization() {
        crate::onnx_runtime::without_cpu(|| {
            let error = super::build_model(std::path::Path::new("unused"))
                .err()
                .expect("unsupported CPU");
            assert_eq!(error, crate::onnx_runtime::CPU_UNSUPPORTED);
        });
    }

    #[test]
    fn builder_reports_missing_files_without_path_or_ort_detail() {
        let missing = std::env::temp_dir().join("voicetypr-onnx-model-does-not-exist");
        let error = super::build_model(&missing).err().expect("missing model");
        if let Err(reason) = crate::onnx_runtime::require_cpu() {
            assert_eq!(error, reason);
            return;
        }
        assert_eq!(
            error,
            "Parakeet model files are missing. Download the model again."
        );
    }

    #[test]
    fn builder_sanitizes_a_real_model_init_failure_without_loading_a_model() {
        let directory = tempfile::tempdir().expect("temp directory");
        std::fs::write(directory.path().join("encoder-model.int8.onnx"), b"invalid")
            .expect("encoder placeholder");
        std::fs::write(
            directory.path().join("decoder_joint-model.int8.onnx"),
            b"invalid",
        )
        .expect("decoder placeholder");
        std::fs::write(directory.path().join("vocab.txt"), b"a\nb\n")
            .expect("vocabulary placeholder");
        let error = super::build_model(directory.path())
            .err()
            .expect("invalid model");
        assert!(!error.contains(&directory.path().display().to_string()));
        assert!(error.starts_with("Parakeet ") || error.starts_with("This CPU"));
    }
}
