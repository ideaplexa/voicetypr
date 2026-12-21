use super::*;

pub(crate) const STORE_FLAG: &str = "eager_final";
pub(crate) const OVERLAP_FLAG: &str = "overlap_final";
pub(super) const TURBO: &str = "large-v3-turbo";
/// Overlap on Whisper stays off. whisper.cpp checks the abort callback on Metal
/// only between its encoder and decoder graphs, so a discarded Turbo speculation
/// kept the engine 450–540 ms after abort-to-release (bound: 150 ms), while an
/// accepted take gains about 189 ms.
pub(super) const WHISPER_OVERLAP_SUPPORTED: bool = false;
pub(super) const PARAKEET: &str = "parakeet";
/// The Parakeet models the overlap speculates for, on the Mac's sidecar.
pub(super) const PARAKEET_OVERLAP_MODELS: [&str; 2] = ["parakeet-tdt-0.6b-v3", "parakeet-ultra"];
pub(super) const EAGER_WAIT: Duration = Duration::from_secs(3);
pub(super) const TICK: Duration = Duration::from_millis(20);
pub(super) const FEED_SECONDS: usize = 30;
pub(super) const CHUNK_FRAMES: usize = 2048;
pub(super) const MAX_CAPTURE_RATE: u32 = 48_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(super) enum Reason {
    None,
    NoModel,
    InputFormat,
    TapGap,
    Short,
    Cancelled,
    Timeout,
    Native,
    Mismatch,
    NoEarly,
    Stale,
    TailSpeech,
    TailUnknown,
    Long,
    Busy,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    Eager,
    Overlap,
}

#[derive(PartialEq, Eq)]
pub(super) struct Key {
    pub(super) mode: Mode,
    pub(super) model: PathBuf,
    pub(super) speed: bool,
    pub(super) language: &'static str,
    pub(super) prompt: String,
    pub(super) sidecar: Option<SidecarKey>,
}

/// What a Parakeet speculation sent the sidecar besides the audio.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct SidecarKey {
    pub(super) model: String,
    pub(super) language: Option<String>,
    pub(super) vocabulary: Vec<crate::parakeet::messages::ParakeetVocabularyTerm>,
}

impl SidecarKey {
    pub(super) fn new<R: Runtime>(
        app: &AppHandle<R>,
        model: &str,
        language: Option<String>,
        generation: Option<u64>,
    ) -> Self {
        let vocabulary = crate::writing::parakeet_vocabulary_for_request(
            app,
            model,
            language.as_deref(),
            None,
            generation,
        );
        Self {
            model: model.to_owned(),
            language,
            vocabulary,
        }
    }
}

pub(super) struct Output {
    pub(super) pieces: Vec<native::Segment>,
    pub(super) samples: usize,
    pub(super) tail: Duration,
    pub(super) cut: Option<usize>,
    pub(super) sidecar: Option<overlap::Transcript>,
}

pub(super) const STAGES: [&str; 7] = [
    "decode", "wav_wait", "read", "hash", "gain", "turn", "repair",
];
pub(super) const NOT_REACHED: u32 = u32::MAX;

pub(super) struct Stages(pub(super) [AtomicU32; STAGES.len()]);

impl Default for Stages {
    fn default() -> Self {
        Self(std::array::from_fn(|_| AtomicU32::new(NOT_REACHED)))
    }
}

impl Stages {
    pub(super) fn set(&self, stage: usize, took: Duration) {
        let ms = u32::try_from(took.as_millis()).unwrap_or(NOT_REACHED - 1);
        self.0[stage].store(ms, Ordering::Relaxed);
    }

    pub(super) fn read(&self) -> [u32; STAGES.len()] {
        self.0.each_ref().map(|stage| stage.load(Ordering::Relaxed))
    }
}

pub(super) struct Pending {
    pub(super) stop: Arc<Signals>,
    pub(super) result: Option<oneshot::Receiver<Result<Output, Reason>>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.abort.store(true, Ordering::Release);
    }
}

pub(crate) struct Take {
    pub(super) key: Option<Key>,
    pub(super) pending: Option<Pending>,
    pub(super) released: Option<Instant>,
    pub(super) tail: Duration,
    pub(super) stages: [u32; STAGES.len()],
    pub(super) windows: u32,
    pub(super) reason: Reason,
    pub(super) attempted: bool,
    pub(super) mode: Mode,
    pub(super) raw: PathBuf,
    pub(super) post_roll_speech: Option<bool>,
}

impl Default for Take {
    fn default() -> Self {
        Self {
            key: None,
            pending: None,
            released: None,
            tail: Duration::ZERO,
            stages: [NOT_REACHED; STAGES.len()],
            windows: 0,
            reason: Reason::NoModel,
            attempted: false,
            mode: Mode::Eager,
            raw: PathBuf::new(),
            post_roll_speech: None,
        }
    }
}

#[derive(Default)]
pub(super) struct Signals {
    pub(super) abort: AtomicBool,
    pub(super) eof: AtomicBool,
    pub(super) wav_ready: AtomicBool,
    pub(super) dropped: AtomicBool,
    pub(super) queued: AtomicUsize,
    pub(super) admitted: AtomicU32,
    pub(super) windows: AtomicU32,
    pub(super) rate: AtomicU32,
    pub(super) delivered: AtomicUsize,
    pub(super) release: OnceLock<usize>,
    pub(super) prefix: OnceLock<overlap::Prefix>,
    pub(super) stages: Stages,
}

pub(super) fn eligible(flag: bool, model: &str) -> bool {
    flag && model == TURBO
}

pub(super) fn mode(eager: bool, overlap: bool, engine: &str, model: &str) -> Option<Mode> {
    let overlap = overlap
        && match engine {
            PARAKEET => PARAKEET_OVERLAP_MODELS.contains(&model),
            "whisper" => WHISPER_OVERLAP_SUPPORTED,
            _ => false,
        };
    if overlap {
        Some(Mode::Overlap)
    } else {
        eligible(eager && engine != PARAKEET, model).then_some(Mode::Eager)
    }
}

pub(super) fn use_window_local(samples: usize) -> bool {
    samples > native::WINDOW + native::LOOKAHEAD
}

pub(super) fn language(lang: Option<&str>) -> &'static str {
    super::languages::validate_language(lang.filter(|lang| *lang != "auto"))
}
