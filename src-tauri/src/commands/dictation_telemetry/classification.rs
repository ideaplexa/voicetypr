use std::time::Instant;

use crate::transcription::engines::ActiveEngineSelection;

pub(crate) fn dictation_engine_kind_from_id(
    engine: &str,
) -> Option<crate::product_analytics::EngineKind> {
    match engine {
        "tinyasr" => Some(crate::product_analytics::EngineKind::TinyAsr),
        "parakeet" => Some(crate::product_analytics::EngineKind::Parakeet),
        "whisper" | "whisper.cpp" => Some(crate::product_analytics::EngineKind::Whisper),
        "remote" => Some(crate::product_analytics::EngineKind::Remote),
        id if crate::cloud_stt::CloudProvider::from_id(id).is_some() => {
            Some(crate::product_analytics::EngineKind::Cloud)
        }
        _ => None,
    }
}

pub(crate) fn dictation_engine_from_id(engine: &str) -> crate::product_analytics::EngineKind {
    dictation_engine_kind_from_id(engine).unwrap_or(crate::product_analytics::EngineKind::Whisper)
}

pub(crate) fn dictation_transport(
    selection: &ActiveEngineSelection,
    ws_final_supplied_text: Option<bool>,
) -> crate::product_analytics::DictationTransport {
    use crate::product_analytics::DictationTransport;
    match selection {
        ActiveEngineSelection::TinyAsr
        | ActiveEngineSelection::Whisper { .. }
        | ActiveEngineSelection::Parakeet { .. } => DictationTransport::Local,
        ActiveEngineSelection::Remote { .. } => DictationTransport::Remote,
        ActiveEngineSelection::Cloud { .. } => match ws_final_supplied_text {
            Some(true) => DictationTransport::Ws,
            Some(false) => DictationTransport::RestFallback,
            None => DictationTransport::Rest,
        },
    }
}

pub(crate) fn stream_opened(generation: u64, provider: crate::cloud_stt::CloudProvider) {
    crate::observability::update(generation, "_ws_provider", provider.id().into());
}

pub(crate) fn ws_attempt(
    generation: u64,
    provider: crate::cloud_stt::CloudProvider,
    supplied_text: bool,
) -> Option<bool> {
    let opened = crate::observability::properties(generation)
        .iter()
        .any(|(key, value)| *key == "_ws_provider" && value == provider.id());
    (supplied_text || opened).then_some(supplied_text)
}

/// One stage of a take, reported as bounded wall-clock milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    /// Stop request until the recorder has stopped (includes post-roll).
    CaptureStop,
    /// Normalising the capture for a local engine.
    Prepare,
    /// Waiting for a keep-warm that held the engine.
    #[cfg(any(test, not(all(target_os = "windows", target_arch = "x86_64"))))]
    EngineWait,
    /// Engine/model load, or time in the engine call outside inference.
    EngineLoad,
    /// Inference, or the provider round trip for cloud engines.
    Inference,
    /// The whole decode step as the take saw it.
    Engine,
    Formatting,
    Polish,
    /// Stop request until the text left the app (paste posted or copied).
    /// Separate from `stop_to_text_ms`, which ends when the text is ready.
    ReleaseToDelivery,
    Insertion,
}

impl Stage {
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::CaptureStop => "capture_stop_ms",
            Self::Prepare => "prepare_ms",
            #[cfg(any(test, not(all(target_os = "windows", target_arch = "x86_64"))))]
            Self::EngineWait => "engine_wait_ms",
            Self::EngineLoad => "engine_load_ms",
            Self::Inference => "inference_ms",
            Self::Engine => "engine_ms",
            Self::Formatting => "formatting_ms",
            Self::Polish => "polish_ms",
            Self::ReleaseToDelivery => "release_to_delivery_ms",
            Self::Insertion => "insertion_ms",
        }
    }
}

pub(crate) fn stage(generation: u64, stage: Stage, ms: u64) {
    crate::observability::update(
        generation,
        stage.key(),
        serde_json::Value::from(ms.min(crate::observability::STAGE_MAX_MS)),
    );
}

pub(crate) fn stage_since(generation: u64, stage_kind: Stage, started: Instant) {
    stage(generation, stage_kind, millis(started));
}

fn millis(started: Instant) -> u64 {
    started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

/// Why a take produced no delivered text. Closed; see `observability::FAILURE_REASONS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailureReason {
    RecorderUnfinalized,
    RecorderIntegrity,
    NoAudio,
    ConfigUnavailable,
    EngineNotReady,
    CloudKeyMissing,
    RemoteOffline,
    PrepareFailed,
    TooShort,
    EngineLoadFailed,
    EngineTimeout,
    EngineFailed,
    SidecarDied,
    ModelUnavailable,
    CloudAuth,
    CloudTransport,
    CloudStorageLimit,
    RemoteAuth,
    RemoteTimeout,
    RemoteConnect,
    RemoteHttp,
    RemoteResponse,
    RemoteInternal,
    NotDelivered,
    PasteFailed,
    CopyFailed,
    NoSpeechGate,
    SilentInput,
    NoSpeechEngine,
}

impl FailureReason {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::RecorderUnfinalized => "recorder_unfinalized",
            Self::RecorderIntegrity => "recorder_integrity",
            Self::NoAudio => "no_audio",
            Self::ConfigUnavailable => "config_unavailable",
            Self::EngineNotReady => "engine_not_ready",
            Self::CloudKeyMissing => "cloud_key_missing",
            Self::RemoteOffline => "remote_offline",
            Self::PrepareFailed => "prepare_failed",
            Self::TooShort => "too_short",
            Self::EngineLoadFailed => "engine_load_failed",
            Self::EngineTimeout => "engine_timeout",
            Self::EngineFailed => "engine_failed",
            Self::SidecarDied => "sidecar_died",
            Self::ModelUnavailable => "model_unavailable",
            Self::CloudAuth => "cloud_auth",
            Self::CloudTransport => "cloud_transport",
            Self::CloudStorageLimit => "cloud_storage_limit",
            Self::RemoteAuth => "remote_auth",
            Self::RemoteTimeout => "remote_timeout",
            Self::RemoteConnect => "remote_connect",
            Self::RemoteHttp => "remote_http",
            Self::RemoteResponse => "remote_response",
            Self::RemoteInternal => "remote_internal",
            Self::NotDelivered => "not_delivered",
            Self::PasteFailed => "paste_failed",
            Self::CopyFailed => "copy_failed",
            Self::NoSpeechGate => "no_speech_gate",
            Self::SilentInput => "silent_input",
            Self::NoSpeechEngine => "no_speech_engine",
        }
    }

    /// From the closed decode-failure class already sent with
    /// `transcription_failed`; an unknown class is a generic engine failure.
    pub(crate) fn from_failure_class(class: &str) -> Self {
        match class {
            "timeout" => Self::EngineTimeout,
            "cloud_storage_limit" => Self::CloudStorageLimit,
            "transport" => Self::CloudTransport,
            "auth" => Self::CloudAuth,
            "model_unavailable" => Self::ModelUnavailable,
            "remote_auth" => Self::RemoteAuth,
            "remote_timeout" => Self::RemoteTimeout,
            "remote_connect" => Self::RemoteConnect,
            "remote_http" => Self::RemoteHttp,
            "remote_response" => Self::RemoteResponse,
            "remote_internal" => Self::RemoteInternal,
            _ => Self::EngineFailed,
        }
    }
}

/// The first reason recorded for a take is its root cause; later ones are consequences.
pub(crate) fn failure(generation: u64, reason: FailureReason) {
    crate::observability::update(generation, "failure_reason", reason.as_str().into());
}

/// OS error class of an I/O failure; never the error text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OsError {
    NoSpace,
    Quota,
    ReadOnly,
    PermissionDenied,
    NotFound,
    TimedOut,
    Other,
}

impl OsError {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::NoSpace => "no_space",
            Self::Quota => "quota",
            Self::ReadOnly => "read_only",
            Self::PermissionDenied => "permission_denied",
            Self::NotFound => "not_found",
            Self::TimedOut => "timed_out",
            Self::Other => "other",
        }
    }

    pub(crate) fn from_kind(kind: std::io::ErrorKind) -> Self {
        use std::io::ErrorKind;
        match kind {
            ErrorKind::StorageFull => Self::NoSpace,
            ErrorKind::QuotaExceeded => Self::Quota,
            ErrorKind::ReadOnlyFilesystem => Self::ReadOnly,
            ErrorKind::PermissionDenied => Self::PermissionDenied,
            ErrorKind::NotFound => Self::NotFound,
            ErrorKind::TimedOut => Self::TimedOut,
            _ => Self::Other,
        }
    }

    /// Reads only the numeric `(os error N)` that `std::io::Error` prints and
    /// classifies it with this platform's own errno/Win32 table.
    pub(crate) fn in_message(message: &str) -> Option<Self> {
        let (_, tail) = message.rsplit_once("(os error ")?;
        let code = tail.split(')').next()?.trim().parse::<i32>().ok()?;
        Some(Self::from_kind(
            std::io::Error::from_raw_os_error(code).kind(),
        ))
    }
}

pub(crate) fn os_error(generation: u64, error: OsError) {
    crate::observability::update(generation, "os_error", error.as_str().into());
}
