//! Closed, per-dictation telemetry for the desktop stop flow.

use std::sync::atomic::Ordering as AtomicOrdering;
use std::time::Instant;
use tauri::{AppHandle, Manager};

use crate::state::AppState;
use crate::transcription::engines::ActiveEngineSelection;
use tauri::async_runtime::Mutex as AsyncMutex;

type DictationRoute = (
    crate::product_analytics::EngineKind,
    String,
    crate::product_analytics::DictationTransport,
);

fn recording_route(remote_online: bool, engine: &str, model: String) -> DictationRoute {
    use crate::product_analytics::{DictationTransport, EngineKind};
    if remote_online {
        (
            EngineKind::Remote,
            "other".to_string(),
            DictationTransport::Remote,
        )
    } else {
        let engine = dictation_engine_from_id(engine);
        let transport = if engine == EngineKind::Cloud {
            DictationTransport::Rest
        } else {
            DictationTransport::Local
        };
        (engine, model, transport)
    }
}

/// Owns exactly one completed event from a real stop through every early exit,
/// including an aborted transcription task. It never stores transcript text.
pub(crate) struct DictationCompletionGuard {
    pub(crate) command_result: Option<bool>,
    pub(crate) facts: crate::product_analytics::DictationFacts,
    stop_requested: Instant,
    text_ready_at: Option<Instant>,
    landing_permitted_at: Option<Instant>,
    native_posted_at: Option<Instant>,
    generation: u64,
    delivered: Option<TakeResult>,
    awaiting_recovery: bool,
    _trace_lease: Option<crate::observability::TraceLease>,
}

impl DictationCompletionGuard {
    pub(crate) async fn new(
        app: &AppHandle,
        stop_requested: Instant,
        metrics: Option<crate::audio::recorder::CaptureAudioMetrics>,
        generation: u64,
    ) -> Self {
        use tauri_plugin_store::StoreExt;
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            crate::whisper::eager_final::released(generation, stop_requested);
            crate::whisper::eager_final::post_roll(
                generation,
                metrics.map(|value| value.post_roll_speech_detected),
            );
        }
        let trace_lease = crate::observability::pin(generation);
        stage_since(generation, Stage::CaptureStop, stop_requested);
        let app_state = app.state::<AppState>();
        let live_preview = app_state
            .recording_live_preview
            .load(AtomicOrdering::SeqCst);
        let remote_online = {
            let remote_settings =
                app.state::<AsyncMutex<crate::remote::settings::RemoteSettings>>();
            let settings = remote_settings.lock().await;
            settings.get_active_connection().is_some_and(|connection| {
                matches!(
                    connection.status,
                    crate::remote::settings::ConnectionStatus::Online
                )
            })
        };
        let (engine, model, transport) = app
            .store("settings")
            .ok()
            .map(|store| {
                let engine = store
                    .get("current_model_engine")
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_default();
                let model = store
                    .get("current_model")
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_default();
                recording_route(remote_online, &engine, model)
            })
            .unwrap_or_else(|| recording_route(remote_online, "whisper", String::new()));
        let app_category = app_state
            .recording_app_context_for(crate::recording::take::TakeId::new(generation))
            .as_ref()
            .map(crate::writing::classify)
            .unwrap_or(crate::writing::AppCategory::Other);
        let mut guard = Self::from_snapshot(
            stop_requested,
            metrics,
            (engine, model, transport),
            live_preview,
            app_category,
        );
        guard.generation = generation;
        guard.command_result = crate::recording::queue::is_command(generation).then_some(false);
        guard._trace_lease = trace_lease;
        guard
    }

    fn from_snapshot(
        stop_requested: Instant,
        metrics: Option<crate::audio::recorder::CaptureAudioMetrics>,
        (engine, model, transport): DictationRoute,
        live_preview: bool,
        app_category: crate::writing::AppCategory,
    ) -> Self {
        Self {
            facts: crate::product_analytics::DictationFacts {
                outcome: crate::product_analytics::DictationOutcome::Cancelled,
                engine,
                model,
                transport,
                live_preview,
                recording_ms: metrics.map(|value| value.duration_ms).unwrap_or(0),
                start_to_first_audio_ms: metrics.and_then(|value| value.start_to_first_audio_ms),
                stop_to_text_ms: 0,
                text_to_landing_ms: None,
                landing_to_posted_ms: None,
                stop_to_posted_ms: None,
                delivery_outcome: crate::product_analytics::DeliveryOutcome::NotAttempted,
                post_roll_speech_detected: metrics
                    .is_some_and(|value| value.post_roll_speech_detected),
                post_roll_interrupted: metrics.is_some_and(|value| value.post_roll_interrupted),
                words: 0,
                polish: crate::product_analytics::PolishOutcome::Disabled,
                paste: crate::product_analytics::DictationPaste::Skipped,
                app_category,
            },
            stop_requested,
            text_ready_at: None,
            landing_permitted_at: None,
            native_posted_at: None,
            generation: 0,
            command_result: None,
            delivered: None,
            awaiting_recovery: false,
            _trace_lease: None,
        }
    }

    pub(crate) fn text_ready(&mut self, text: &str) {
        if self.text_ready_at.is_none() {
            self.text_ready_at = Some(Instant::now());
            self.refresh_stage_durations();
        }
        self.facts.words = text.split_whitespace().count();
    }

    pub(crate) fn landing_permitted(&mut self) {
        if self.text_ready_at.is_some() && self.landing_permitted_at.is_none() {
            self.landing_permitted_at = Some(Instant::now());
            self.refresh_stage_durations();
        }
    }

    pub(crate) fn native_posted(&mut self) {
        if self.landing_permitted_at.is_some() && self.native_posted_at.is_none() {
            self.native_posted_at = Some(Instant::now());
            self.refresh_stage_durations();
        }
    }

    fn refresh_stage_durations(&mut self) {
        if let Some(text_ready) = self.text_ready_at {
            self.facts.stop_to_text_ms = millis_between(self.stop_requested, text_ready);
        }
        if let (Some(text_ready), Some(landing)) = (self.text_ready_at, self.landing_permitted_at) {
            self.facts.text_to_landing_ms = Some(millis_between(text_ready, landing));
        }
        if let (Some(landing), Some(posted)) = (self.landing_permitted_at, self.native_posted_at) {
            self.facts.landing_to_posted_ms = Some(millis_between(landing, posted));
            self.facts.stop_to_posted_ms = Some(millis_between(self.stop_requested, posted));
        }
    }

    fn settle_delivery_outcome(&mut self) {
        if self.facts.delivery_outcome == crate::product_analytics::DeliveryOutcome::NotAttempted
            && self.facts.outcome == crate::product_analytics::DictationOutcome::Cancelled
        {
            self.facts.delivery_outcome = crate::product_analytics::DeliveryOutcome::Cancelled;
        }
    }

    /// The take ends without text for `reason`.
    pub(crate) fn fail(&mut self, reason: FailureReason) {
        self.facts.outcome = crate::product_analytics::DictationOutcome::Failed;
        failure(self.generation, reason);
    }

    /// The take ends as no speech (or an empty capture) for `reason`.
    pub(crate) fn no_text(
        &mut self,
        outcome: crate::product_analytics::DictationOutcome,
        reason: FailureReason,
    ) {
        self.facts.outcome = outcome;
        failure(self.generation, reason);
    }

    /// A recorder stop error: its kind and, when it carries one, the OS error class.
    pub(crate) fn recorder_failed(&mut self, integrity: bool, error: Option<OsError>) {
        self.fail(if integrity {
            FailureReason::RecorderIntegrity
        } else {
            FailureReason::RecorderUnfinalized
        });
        self.stop_os_error(error);
    }

    /// An OS error the recorder reported on a stop that still finalized. The
    /// class is recorded on its own, so a full disk during a sample write is
    /// not lost just because the WAV happened to close.
    pub(crate) fn stop_os_error(&self, error: Option<OsError>) {
        if let Some(error) = error {
            os_error(self.generation, error);
        }
    }

    /// A decode failure: its closed class, and the engine-process death that
    /// the class cannot express. `message` is inspected locally, never sent.
    pub(crate) fn engine_failed(&self, class: &str, message: &str) {
        let reason = if message.contains("sidecar terminated") {
            FailureReason::SidecarDied
        } else {
            FailureReason::from_failure_class(class)
        };
        failure(self.generation, reason);
    }

    pub(crate) fn stage_since(&self, stage_kind: Stage, started: Instant) {
        stage_since(self.generation, stage_kind, started);
    }

    pub(crate) fn writing(&self, timings: &crate::writing::WritingStageTimings) {
        stage(self.generation, Stage::Formatting, timings.deterministic_ms);
        if let Some(ms) = timings.ai_polish_ms {
            stage(self.generation, Stage::Polish, ms);
        }
    }

    pub(crate) fn history_saved(&mut self, saved: bool) {
        if self.delivered == Some(TakeResult::Incomplete) {
            self.delivered = Some(if saved {
                TakeResult::HistoryOnly
            } else {
                TakeResult::Lost
            });
        }
    }

    pub(crate) fn delivery_started(&mut self) {
        self.delivered = Some(TakeResult::Unknown);
    }

    pub(crate) fn awaiting_recovery(mut self) -> Self {
        self.awaiting_recovery = true;
        self
    }

    #[cfg(test)]
    fn confirm_delivered_for_harness(&mut self) {
        self.delivered = Some(TakeResult::DeliveredConfirmed);
    }

    pub(crate) fn command(&mut self, ok: bool) {
        self.delivered = ok.then_some(TakeResult::Command);
        self.facts.outcome = if ok {
            crate::product_analytics::DictationOutcome::Delivered
        } else {
            crate::product_analytics::DictationOutcome::Failed
        };
        if !ok {
            failure(self.generation, FailureReason::NotDelivered);
        }
    }

    /// Where the text went, and how long insertion took.
    ///
    /// Also updates `facts.delivery_outcome`, `facts.outcome`, and `facts.paste`
    /// immediately so that if the surrounding task is aborted during post-delivery
    /// cleanup (e.g. `give_back.finish().await`), the dropped guard never reports
    /// an already-posted paste or write as `cancelled`.
    pub(crate) fn delivery(&mut self, delivery: &crate::recording::delivery::Delivery) {
        use crate::product_analytics::{DictationOutcome, DictationPaste};
        use crate::recording::delivery::Delivery;
        self.facts.delivery_outcome = delivery.analytics_outcome();
        let (outcome, paste, result, ms) = match *delivery {
            Delivery::Discarded => (
                DictationOutcome::Cancelled,
                DictationPaste::Skipped,
                TakeResult::Cancelled,
                None,
            ),
            Delivery::Held => (
                DictationOutcome::Delivered,
                DictationPaste::Skipped,
                TakeResult::Held,
                None,
            ),
            Delivery::Written { ms } => (
                DictationOutcome::Delivered,
                DictationPaste::Skipped,
                TakeResult::DirectWrite,
                Some(ms),
            ),
            Delivery::Pasted { posted: true, ms } => (
                DictationOutcome::Delivered,
                DictationPaste::Succeeded,
                TakeResult::PastePosted,
                Some(ms),
            ),
            Delivery::Pasted { posted: false, ms } => (
                DictationOutcome::Delivered,
                DictationPaste::Failed,
                TakeResult::DeferredToClipboard,
                Some(ms),
            ),
            Delivery::NoPermission { ms } => {
                failure(self.generation, FailureReason::PasteFailed);
                crate::observability::update(
                    self.generation,
                    "paste_block",
                    "accessibility_off".into(),
                );
                (
                    DictationOutcome::Failed,
                    DictationPaste::Failed,
                    TakeResult::DeferredToClipboard,
                    Some(ms),
                )
            }
            Delivery::PasteFailed { ms } => {
                failure(self.generation, FailureReason::PasteFailed);
                (
                    DictationOutcome::Failed,
                    DictationPaste::Failed,
                    TakeResult::Incomplete,
                    Some(ms),
                )
            }
            Delivery::PasteUncertain { ms } => {
                failure(self.generation, FailureReason::PasteFailed);
                (
                    DictationOutcome::Failed,
                    DictationPaste::Failed,
                    TakeResult::Unknown,
                    Some(ms),
                )
            }
            Delivery::Copied { ms } => (
                DictationOutcome::Delivered,
                DictationPaste::Skipped,
                TakeResult::Copied,
                Some(ms),
            ),
            Delivery::CopyFailed { ms } => {
                failure(self.generation, FailureReason::CopyFailed);
                (
                    DictationOutcome::Failed,
                    DictationPaste::Skipped,
                    TakeResult::Incomplete,
                    Some(ms),
                )
            }
            Delivery::Returned => (
                DictationOutcome::Delivered,
                DictationPaste::Skipped,
                TakeResult::Incomplete,
                None,
            ),
        };
        self.facts.outcome = outcome;
        self.facts.paste = paste;
        self.delivered = Some(result);
        // Stop-to-delivery measures text out of the app. A take held on a card,
        // discarded, or whose copy failed never put text anywhere.
        let text_left_the_app = matches!(
            *delivery,
            Delivery::Pasted { .. }
                | Delivery::NoPermission { .. }
                | Delivery::Written { .. }
                | Delivery::Copied { .. }
        );
        if text_left_the_app {
            stage_since(
                self.generation,
                Stage::ReleaseToDelivery,
                self.stop_requested,
            );
        }
        if let Some(ms) = ms {
            stage(self.generation, Stage::Insertion, ms);
        }
    }

    fn settle_trace(&self) {
        let saved = crate::observability::properties(self.generation);
        let flag = |key: &str| {
            saved
                .iter()
                .any(|(k, value)| *k == key && value.as_bool() == Some(true))
        };
        let kept = saved.iter().any(|(k, value)| {
            *k == "recovery_kind" && value.as_str().is_some_and(|kind| kind != "none")
        });
        let result = if self.delivered.is_none() && flag("_cancel_requested") {
            TakeResult::Cancelled
        } else if self.awaiting_recovery && !kept && !flag("kept_storage_failed") {
            TakeResult::Unknown
        } else if self.delivered.is_none() && self.facts.words > 0 {
            TakeResult::Incomplete
        } else {
            TakeResult::resolve(
                self.facts.outcome,
                self.delivered,
                kept,
                flag("kept_storage_failed"),
            )
        };
        crate::observability::update(self.generation, "take_result", result.as_str().into());
        let fallback_recorded = saved.iter().any(|(k, _)| *k == "engine_fallback");
        if !fallback_recorded
            && self.facts.transport == crate::product_analytics::DictationTransport::RestFallback
        {
            crate::observability::update(self.generation, "engine_fallback", "ws_to_rest".into());
        }
    }
}

fn millis_between(start: Instant, end: Instant) -> u64 {
    end.saturating_duration_since(start)
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

impl Drop for DictationCompletionGuard {
    fn drop(&mut self) {
        if !crate::observability::claim_completion(self.generation) {
            return;
        }
        if let Some(success) = self.command_result {
            if let Some(epoch) = crate::observability::take_epoch(self.generation) {
                crate::product_analytics::capture_at_epoch(
                    crate::product_analytics::ProductEvent::CommandModeCompleted { success },
                    self.generation,
                    Some(epoch),
                );
            }
            return;
        }
        if self.text_ready_at.is_none() {
            self.facts.stop_to_text_ms = self
                .stop_requested
                .elapsed()
                .as_millis()
                .min(u128::from(u64::MAX)) as u64;
        }
        self.settle_delivery_outcome();
        self.settle_trace();
        // The take belongs to the consent epoch it started under: a take that
        // began with sharing off is never sent, and one whose epoch was revoked
        // mid-take is dropped rather than accepted under the new epoch.
        let Some(epoch) = crate::observability::take_epoch(self.generation) else {
            return;
        };
        crate::product_analytics::capture_at_epoch(
            crate::product_analytics::build_dictation_completed(self.facts.clone()),
            self.generation,
            Some(epoch),
        );
    }
}

pub(crate) fn dictation_engine_kind_from_id(
    engine: &str,
) -> Option<crate::product_analytics::EngineKind> {
    match engine {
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
        ActiveEngineSelection::Whisper { .. } | ActiveEngineSelection::Parakeet { .. } => {
            DictationTransport::Local
        }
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

/// A take whose capture is being handed to the kept-take store.
pub(crate) fn kept(generation: u64, kind: crate::recording::island::RecoveryKind) {
    if let Ok(kind) = serde_json::to_value(kind) {
        crate::observability::update(generation, "recovery_kind", kind);
    }
}

pub(crate) fn kept_storage_failed(generation: u64) {
    crate::observability::update(generation, "kept_storage_failed", true.into());
}

/// The live preview stream to the engine failed while the take was recording.
pub(crate) fn preview_stream_failed(generation: u64) {
    crate::observability::update(generation, "preview_stream_failed", true.into());
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn paste_blocked(generation: u64, block: crate::insertion::menu_tracking::PasteBlock) {
    crate::observability::update(generation, "paste_block", block.as_str().into());
}

#[cfg(any(test, not(all(target_os = "windows", target_arch = "x86_64"))))]
pub(crate) fn engine_reload(generation: u64, reload: crate::parakeet::keep_warm::TakeReload) {
    crate::observability::update(generation, "engine_reload", reload.as_str().into());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EngineFallback {
    Model,
    /// Whisper's Vulkan sidecar failed and the take re-ran on the CPU. That
    /// path is Windows-only, so the variant has no producer elsewhere.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    GpuToCpu,
}

pub(crate) fn engine_fallback(generation: u64, fallback: EngineFallback) {
    let value = match fallback {
        EngineFallback::Model => "model",
        EngineFallback::GpuToCpu => "gpu_to_cpu",
    };
    crate::observability::update(generation, "engine_fallback", value.into());
}

/// Free space on the capture volume and memory headroom, sampled off the start
/// path as closed buckets. A take that ends first reports `unknown`.
pub(crate) fn sample_take_resources(generation: u64, capture_dir: Option<std::path::PathBuf>) {
    if crate::observability::take_epoch(generation).is_none() {
        return;
    }
    tauri::async_runtime::spawn_blocking(move || {
        let free = capture_dir
            .and_then(|dir| crate::parakeet::download::available_space(&dir, "capture").ok());
        crate::observability::update(generation, "disk_free", disk_free_bucket(free).into());
        let mut system = sysinfo::System::new();
        system.refresh_memory();
        crate::observability::update(
            generation,
            "memory_pressure",
            memory_pressure_bucket(system.available_memory(), system.total_memory()).into(),
        );
    });
}

pub(crate) fn disk_free_bucket(bytes: Option<u64>) -> &'static str {
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * MB;
    match bytes {
        None => "unknown",
        Some(b) if b < 256 * MB => "lt_256mb",
        Some(b) if b < GB => "256mb_1gb",
        Some(b) if b < 5 * GB => "1_5gb",
        Some(b) if b < 20 * GB => "5_20gb",
        Some(_) => "gte_20gb",
    }
}

/// Available share of physical memory: >= 20 % normal, 10-20 % elevated,
/// 5-10 % high, below 5 % critical.
pub(crate) fn memory_pressure_bucket(available: u64, total: u64) -> &'static str {
    if total == 0 {
        return "unknown";
    }
    let percent = u128::from(available.min(total)) * 100 / u128::from(total);
    match percent {
        20.. => "normal",
        10..=19 => "elevated",
        5..=9 => "high",
        _ => "critical",
    }
}

/// Where the take's text ended up, from the delivery step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TakeResult {
    /// The paste shortcut was posted at the cursor. Whether the text became
    /// visible is not observable from the app; only a controlled harness proves it.
    PastePosted,
    DirectWrite,
    Unknown,
    /// Visible text at the intended cursor was confirmed by a controlled
    /// harness (a document this repo opens and reads back). Never set in
    /// production: the app cannot observe another app's text, so nothing here
    /// constructs it outside `confirm_delivered_for_harness`.
    #[cfg(test)]
    DeliveredConfirmed,
    /// Text existed but the take ended before it left the app (an aborted
    /// task): neither delivered nor provably lost.
    Incomplete,
    Copied,
    DeferredToClipboard,
    Held,
    HistoryOnly,
    KeptForRetry,
    NoSpeech,
    Cancelled,
    Lost,
    Command,
}

impl TakeResult {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::PastePosted => "paste_posted",
            Self::DirectWrite => "direct_write",
            Self::Unknown => "unknown",
            #[cfg(test)]
            Self::DeliveredConfirmed => "delivered_confirmed",
            Self::Incomplete => "incomplete",
            Self::Copied => "copied",
            Self::DeferredToClipboard => "deferred_to_clipboard",
            Self::Held => "held",
            Self::HistoryOnly => "history_only",
            Self::KeptForRetry => "kept_for_retry",
            Self::NoSpeech => "no_speech",
            Self::Cancelled => "cancelled",
            Self::Lost => "lost",
            Self::Command => "command",
        }
    }

    /// One take, one result, and every value is an observation. The ambiguous
    /// cases stay distinct on purpose:
    ///
    /// - `deferred_to_clipboard`: the text is on the clipboard, not at the cursor.
    /// - `paste_posted`: the shortcut was posted; visibility is unproven.
    /// - `delivered_confirmed`: a controlled harness read the text back.
    /// - `kept_for_retry`: no text, but the capture is indexed in the kept-take store and retryable.
    /// - `lost`: no text and no retryable recovery clip was stored (including when kept storage failed;
    ///   an unindexed temp fallback file is not user-recoverable in the app).
    /// - `incomplete`: the take ended before the text left the app.
    ///
    /// A paste shortcut never resolves to a delivered value: nothing in the app
    /// can see another window's text, so "delivered" is never inferred.
    pub(crate) fn resolve(
        outcome: crate::product_analytics::DictationOutcome,
        delivered: Option<Self>,
        kept: bool,
        kept_storage_failed: bool,
    ) -> Self {
        use crate::product_analytics::DictationOutcome;
        if let Some(result) = delivered {
            return result;
        }
        match outcome {
            DictationOutcome::Cancelled => Self::Cancelled,
            DictationOutcome::NoSpeech => Self::NoSpeech,
            DictationOutcome::Delivered => Self::Incomplete,
            DictationOutcome::Empty | DictationOutcome::Failed if kept && !kept_storage_failed => {
                Self::KeptForRetry
            }
            DictationOutcome::Empty | DictationOutcome::Failed => Self::Lost,
        }
    }
}

#[cfg(test)]
mod failure_telemetry_tests {
    use super::*;
    use crate::product_analytics::DictationOutcome;
    use crate::recording::delivery::Delivery;

    fn new_guard(generation: u64) -> DictationCompletionGuard {
        let mut guard = DictationCompletionGuard::from_snapshot(
            Instant::now(),
            None,
            recording_route(false, "parakeet", "parakeet-tdt-0.6b-v2".to_string()),
            false,
            crate::writing::AppCategory::Other,
        );
        guard.generation = generation;
        crate::observability::begin(generation);
        guard._trace_lease = crate::observability::pin(generation);
        guard
    }

    fn trace_value(generation: u64, key: &str) -> Option<serde_json::Value> {
        crate::observability::properties(generation)
            .into_iter()
            .find(|(k, _)| *k == key)
            .map(|(_, value)| value)
    }

    /// Dropping the guard during post-delivery cleanup (e.g. `give_back.finish().await`)
    /// must still report the recorded delivery outcome instead of default `Cancelled`.
    #[test]
    fn abort_after_delivery_never_reports_posted_paste_as_cancelled() {
        let generation = 4419;
        let mut guard = new_guard(generation);
        let _lease = crate::observability::pin(generation);
        guard.delivery(&Delivery::Pasted {
            posted: true,
            ms: 14,
        });
        guard.settle_delivery_outcome();
        assert_eq!(guard.facts.outcome, DictationOutcome::Delivered);
        assert_eq!(
            guard.facts.delivery_outcome,
            crate::product_analytics::DeliveryOutcome::Pasted
        );
        assert_eq!(
            guard.facts.paste,
            crate::product_analytics::DictationPaste::Succeeded
        );
        drop(guard);
        assert_eq!(
            trace_value(generation, "take_result"),
            Some("paste_posted".into())
        );
    }

    /// A stall paid by the take is told apart from a take that waited on a warm.
    #[test]
    fn a_paid_reload_is_told_apart_from_a_take_that_waited_on_a_warm() {
        let slow = crate::parakeet::keep_warm::TakeReload::classify(0, 15_457, 18.36);
        let waited = crate::parakeet::keep_warm::TakeReload::classify(12_700, 90, 5.0);
        let fast = crate::parakeet::keep_warm::TakeReload::classify(0, 226, 18.36);
        assert_eq!(slow.as_str(), "paid_by_take");
        assert_eq!(waited.as_str(), "waited_on_warm");
        assert_eq!(fast.as_str(), "none");

        let generation = 4101;
        let _guard = new_guard(generation);
        engine_reload(generation, slow);
        assert_eq!(
            trace_value(generation, "engine_reload")
                .as_ref()
                .and_then(|v| v.as_str()),
            Some("paid_by_take")
        );

        stage(generation, Stage::EngineWait, 0);
        stage(generation, Stage::EngineLoad, 17);
        stage(generation, Stage::Inference, 15_457);
        assert_eq!(
            trace_value(generation, "inference_ms").and_then(|v| v.as_u64()),
            Some(15_457)
        );
        assert_eq!(
            trace_value(generation, "engine_load_ms").and_then(|v| v.as_u64()),
            Some(17)
        );
    }

    /// A recorder stop that failed to finalise the WAV on a full disk is told
    /// apart from a general failure: reason plus the OS error class.
    #[test]
    fn a_full_disk_stop_error_names_no_space_and_the_recorded_reason() {
        // The classifier reads the number with this platform's own table, so the
        // fixture must use this platform's disk-full code: ENOSPC is 28 on Unix
        // and ERROR_DISK_FULL is 112 on Windows, where 28 means out-of-paper.
        let code = if cfg!(windows) { 112 } else { 28 };
        let error = format!("WAV finalize failed: disk full (os error {code})");
        let class = OsError::in_message(&error);
        assert_eq!(class.map(OsError::as_str), Some("no_space"));
        assert_eq!(
            OsError::in_message("Recorder error: failed to stop within timeout"),
            None
        );

        let generation = 4202;
        let mut guard = new_guard(generation);
        guard.recorder_failed(false, class);
        assert_eq!(guard.facts.outcome, DictationOutcome::Failed);
        assert_eq!(
            trace_value(generation, "failure_reason").and_then(|v| v.as_str().map(str::to_string)),
            Some("recorder_unfinalized".to_string())
        );
        assert_eq!(
            trace_value(generation, "os_error").and_then(|v| v.as_str().map(str::to_string)),
            Some("no_space".to_string())
        );
    }

    /// Text left on the clipboard is `deferred_to_clipboard`, never "delivered".
    #[test]
    fn a_deferred_paste_is_its_own_result_with_its_reason() {
        let generation = 4303;
        let mut guard = new_guard(generation);
        guard.delivery(&Delivery::Pasted {
            posted: false,
            ms: 120,
        });
        guard.facts.outcome = DictationOutcome::Delivered;
        guard.settle_trace();
        assert_eq!(
            trace_value(generation, "take_result").and_then(|v| v.as_str().map(str::to_string)),
            Some("deferred_to_clipboard".to_string())
        );
        assert_eq!(
            trace_value(generation, "release_to_delivery_ms").and_then(|v| v.as_u64()),
            Some(0) // measured from a snapshot stop; here only presence matters
        );

        let posted = 4304;
        let mut guard = new_guard(posted);
        guard.delivery(&Delivery::Pasted {
            posted: true,
            ms: 90,
        });
        guard.facts.outcome = DictationOutcome::Delivered;
        guard.settle_trace();
        assert_eq!(
            trace_value(posted, "take_result").and_then(|v| v.as_str().map(str::to_string)),
            Some("paste_posted".to_string())
        );
    }

    /// A kept take is `kept_for_retry`; a take that could not be kept is `lost`.
    #[test]
    fn a_kept_take_and_a_lost_take_are_different_results() {
        let kept = 4405;
        let mut guard = new_guard(kept);
        guard.fail(FailureReason::EngineFailed);
        crate::observability::update(kept, "recovery_kind", "engine_failed".into());
        guard.settle_trace();
        assert_eq!(
            trace_value(kept, "take_result").and_then(|v| v.as_str().map(str::to_string)),
            Some("kept_for_retry".to_string())
        );

        let lost = 4406;
        let mut guard = new_guard(lost);
        guard.fail(FailureReason::EngineFailed);
        crate::observability::update(lost, "recovery_kind", "engine_failed".into());
        kept_storage_failed(lost);
        guard.settle_trace();
        assert_eq!(
            trace_value(lost, "take_result").and_then(|v| v.as_str().map(str::to_string)),
            Some("lost".to_string())
        );
    }

    /// The confirmed value has one producer, the harness, and it can be set.
    #[test]
    fn the_harness_is_the_only_producer_of_a_confirmed_delivery() {
        let generation = 4551;
        let mut guard = new_guard(generation);
        let _lease = crate::observability::pin(generation);
        guard.confirm_delivered_for_harness();
        drop(guard);
        assert_eq!(
            trace_value(generation, "take_result").and_then(|v| v.as_str().map(str::to_string)),
            Some("delivered_confirmed".to_string())
        );
    }

    /// A confirmed delivery is only ever the harness's observable value and is
    /// never produced by the delivery path itself.
    #[test]
    fn a_paste_shortcut_is_never_reported_as_confirmed() {
        let generation = 4555;
        let mut guard = new_guard(generation);
        guard.delivery(&Delivery::Pasted {
            posted: true,
            ms: 40,
        });
        guard.facts.outcome = DictationOutcome::Delivered;
        guard.settle_trace();
        assert_ne!(
            trace_value(generation, "take_result").and_then(|v| v.as_str().map(str::to_string)),
            Some("delivered_confirmed".to_string())
        );
    }

    /// One take reports exactly one result, whatever combination arrives.
    #[test]
    fn one_take_reports_exactly_one_result() {
        let generation = 4507;
        let mut guard = new_guard(generation);
        guard.delivery(&Delivery::Pasted {
            posted: false,
            ms: 20,
        });
        guard.fail(FailureReason::PasteFailed);
        guard.settle_trace();
        guard.settle_trace();
        let results: Vec<_> = crate::observability::properties(generation)
            .into_iter()
            .filter(|(k, _)| *k == "take_result")
            .collect();
        assert_eq!(results.len(), 1);
        // The delivery step is what the user saw; a later failure does not relabel it.
        assert_eq!(results[0].1.as_str(), Some("deferred_to_clipboard"));
        drop(guard);
        assert!(!crate::observability::claim_completion(generation));
    }

    #[test]
    fn queued_recovery_reports_only_after_the_actual_handoff() {
        for (generation, success, expected) in [
            (4751, Some(true), "kept_for_retry"),
            (4752, Some(false), "lost"),
            (4753, None, "unknown"),
        ] {
            let mut guard = new_guard(generation).awaiting_recovery();
            let _lease = crate::observability::pin(generation);
            guard.fail(FailureReason::EngineNotReady);
            assert_eq!(trace_value(generation, "take_result"), None);
            match success {
                Some(true) => kept(
                    generation,
                    crate::recording::island::RecoveryKind::ModelMissing,
                ),
                Some(false) => kept_storage_failed(generation),
                None => {}
            }
            drop(guard);
            assert_eq!(
                trace_value(generation, "take_result"),
                Some(expected.into())
            );
        }
    }

    #[test]
    fn invalid_trace_values_fail_closed_before_the_sdk() {
        let _guard = new_guard(4754);
        crate::observability::update(4754, "os_error", "raw error".into());
        assert!(crate::observability::completion_properties(4754).is_none());
        crate::observability::update(4754, "os_error", "none".into());
        crate::observability::update(4754, "inference_ms", 600_001.into());
        assert!(crate::observability::completion_properties(4754).is_none());
        stage(4754, Stage::Inference, 600_001);
        let properties = crate::observability::completion_properties(4754).unwrap();
        assert!(properties.contains(&("inference_ms", 600_000.into())));
        assert!(properties.iter().all(|(key, _)| !key.starts_with('_')));
    }

    #[test]
    fn a_different_or_unopened_stream_is_not_a_fallback() {
        use crate::cloud_stt::CloudProvider::{Deepgram, Soniox};
        let _guard = new_guard(4761);
        assert_eq!(ws_attempt(4761, Soniox, false), None);
        stream_opened(4761, Soniox);
        assert_eq!(ws_attempt(4761, Deepgram, false), None);
        assert_eq!(ws_attempt(4761, Soniox, false), Some(false));
        assert_eq!(ws_attempt(4761, Soniox, true), Some(true));
    }

    #[test]
    fn cancellation_before_dispatch_or_handoff_is_explicit() {
        for generation in [4762, 4763] {
            let mut guard = new_guard(generation);
            if generation == 4762 {
                guard.text_ready("test");
            } else {
                guard = guard.awaiting_recovery();
            }
            crate::recording::queue::abort_task(generation);
            guard.settle_trace();
            assert_eq!(
                trace_value(generation, "take_result"),
                Some("cancelled".into())
            );
        }
    }

    #[test]
    fn interrupted_dispatch_is_unknown_and_a_direct_write_is_not_a_shortcut() {
        let mut guard = new_guard(4725);
        guard.text_ready("test");
        guard.delivery_started();
        guard.settle_trace();
        assert_eq!(trace_value(4725, "take_result"), Some("unknown".into()));
        let mut direct = new_guard(4726);
        direct.delivery(&Delivery::Written { ms: 12 });
        direct.settle_trace();
        assert_eq!(
            trace_value(4726, "take_result"),
            Some("direct_write".into())
        );
        assert!(trace_value(4726, "release_to_delivery_ms").is_some());
    }

    #[test]
    fn history_only_requires_a_completed_save() {
        let mut guard = new_guard(4727);
        guard.delivery(&Delivery::CopyFailed { ms: 1 });
        guard.settle_trace();
        assert_eq!(trace_value(4727, "take_result"), Some("incomplete".into()));
        guard.history_saved(true);
        guard.settle_trace();
        assert_eq!(
            trace_value(4727, "take_result"),
            Some("history_only".into())
        );
    }

    #[test]
    fn every_ending_has_one_explicit_result() {
        use crate::product_analytics::DictationOutcome as Outcome;
        let cases = [
            (Outcome::Cancelled, None, false, TakeResult::Cancelled),
            (
                Outcome::Cancelled,
                Some(TakeResult::Unknown),
                false,
                TakeResult::Unknown,
            ),
            (Outcome::NoSpeech, None, false, TakeResult::NoSpeech),
            // An empty capture is not evidence of silence: it is a take with
            // no text, so it is kept or lost like any other.
            (Outcome::Empty, None, false, TakeResult::Lost),
            (Outcome::Empty, None, true, TakeResult::KeptForRetry),
            // Text was ready but the take ended before delivery.
            (Outcome::Delivered, None, false, TakeResult::Incomplete),
            (
                Outcome::Delivered,
                Some(TakeResult::PastePosted),
                false,
                TakeResult::PastePosted,
            ),
            (
                Outcome::Delivered,
                Some(TakeResult::DeferredToClipboard),
                false,
                TakeResult::DeferredToClipboard,
            ),
            (Outcome::Failed, None, true, TakeResult::KeptForRetry),
            (Outcome::Failed, None, false, TakeResult::Lost),
        ];
        for (outcome, delivered, kept, expected) in cases {
            assert_eq!(
                TakeResult::resolve(outcome, delivered, kept, false),
                expected,
                "{outcome:?} delivered={delivered:?} kept={kept}"
            );
        }
        // A take that could not even be kept is lost, never kept_for_retry.
        assert_eq!(
            TakeResult::resolve(Outcome::Failed, None, true, true),
            TakeResult::Lost
        );
        // A paste shortcut never becomes a delivered value on its own.
        assert_ne!(
            TakeResult::resolve(Outcome::Failed, Some(TakeResult::PastePosted), true, false),
            TakeResult::DeliveredConfirmed
        );
    }

    /// An empty capture is not proof of silence, and a take that ended with
    /// text ready but no delivery says `incomplete`, never `cancelled`.
    #[test]
    fn a_take_with_no_text_never_claims_silence_and_one_with_text_is_incomplete() {
        let empty = 4701;
        let mut guard = new_guard(empty);
        guard.no_text(DictationOutcome::Empty, FailureReason::TooShort);
        guard.settle_trace();
        assert_eq!(
            trace_value(empty, "take_result").and_then(|v| v.as_str().map(str::to_string)),
            Some("lost".to_string())
        );

        let ready = 4702;
        let mut guard = new_guard(ready);
        guard.text_ready("two words");
        // The task ends without ever reaching a delivery step.
        guard.facts.outcome = DictationOutcome::Cancelled;
        guard.settle_trace();
        assert_eq!(
            trace_value(ready, "take_result").and_then(|v| v.as_str().map(str::to_string)),
            Some("incomplete".to_string())
        );
    }

    /// A paste whose result the OS would not confirm is unknown even when
    /// History has a copy: it may already have reached the cursor.
    #[test]
    fn an_uncertain_paste_is_unknown_and_history_does_not_relabel_it() {
        let generation = 4729;
        let mut guard = new_guard(generation);
        guard.delivery(&Delivery::PasteUncertain { ms: 40 });
        guard.history_saved(true);
        guard.settle_trace();
        assert_eq!(
            trace_value(generation, "take_result").and_then(|v| v.as_str().map(str::to_string)),
            Some("unknown".to_string())
        );
        assert_eq!(
            trace_value(generation, "failure_reason").and_then(|v| v.as_str().map(str::to_string)),
            Some("paste_failed".to_string())
        );
        assert_eq!(trace_value(generation, "release_to_delivery_ms"), None);
        assert!(trace_value(generation, "insertion_ms").is_some());
    }

    /// History refused the text, so `history_only` would be a lie.
    #[test]
    fn a_history_save_that_failed_is_not_history_only() {
        let generation = 4711;
        let mut guard = new_guard(generation);
        guard.delivery(&Delivery::PasteFailed { ms: 40 });
        guard.facts.outcome = DictationOutcome::Failed;
        guard.history_saved(false);
        guard.settle_trace();
        assert_eq!(
            trace_value(generation, "take_result").and_then(|v| v.as_str().map(str::to_string)),
            Some("lost".to_string())
        );
    }

    /// Stop-to-delivery is measured only when text actually left the app.
    #[test]
    fn a_held_take_records_no_release_to_delivery() {
        for (generation, delivery) in [
            (4721u64, Delivery::Held),
            (4722, Delivery::Discarded),
            (4723, Delivery::PasteFailed { ms: 1 }),
            (4724, Delivery::CopyFailed { ms: 2 }),
        ] {
            let mut guard = new_guard(generation);
            guard.delivery(&delivery);
            guard.settle_trace();
            assert_eq!(
                trace_value(generation, "release_to_delivery_ms"),
                None,
                "{delivery:?} recorded a delivery that never happened"
            );
        }
    }

    /// A recorder stop error keeps its OS class even when the WAV finalized.
    #[test]
    fn a_stop_error_that_still_finalized_keeps_its_os_class() {
        let generation = 4731;
        let guard = new_guard(generation);
        let code = if cfg!(windows) { 112 } else { 28 };
        guard.stop_os_error(OsError::in_message(&format!(
            "write failed (os error {code})"
        )));
        assert_eq!(
            trace_value(generation, "os_error").and_then(|v| v.as_str().map(str::to_string)),
            Some("no_space".to_string())
        );
    }

    /// A stale reason never overwrites the root cause a take already has.
    #[test]
    fn the_first_failure_reason_wins() {
        let generation = 4608;
        let _guard = new_guard(generation);
        failure(generation, FailureReason::EngineTimeout);
        failure(generation, FailureReason::PasteFailed);
        assert_eq!(
            trace_value(generation, "failure_reason").and_then(|v| v.as_str().map(str::to_string)),
            Some("engine_timeout".to_string())
        );
    }

    /// Release-to-delivery is separate from stop-to-text and bounded.
    #[test]
    fn release_to_delivery_is_reported_separately_from_stop_to_text() {
        let generation = 4709;
        let mut guard = new_guard(generation);
        guard.facts.stop_to_text_ms = 400;
        guard.delivery(&Delivery::Pasted {
            posted: true,
            ms: 75,
        });
        let saved = crate::observability::properties(generation);
        let value = |key: &str| {
            saved
                .iter()
                .find(|(k, _)| *k == key)
                .and_then(|(_, v)| v.as_u64())
        };
        assert!(value("release_to_delivery_ms").is_some());
        assert_eq!(value("insertion_ms"), Some(75));
        assert_eq!(guard.facts.stop_to_text_ms, 400);
    }

    /// Disk and memory buckets are closed and monotone.
    #[test]
    fn resource_buckets_are_closed() {
        let mb = 1024 * 1024;
        assert_eq!(disk_free_bucket(None), "unknown");
        assert_eq!(disk_free_bucket(Some(10 * mb)), "lt_256mb");
        assert_eq!(disk_free_bucket(Some(500 * mb)), "256mb_1gb");
        assert_eq!(disk_free_bucket(Some(3 * 1024 * mb)), "1_5gb");
        assert_eq!(disk_free_bucket(Some(10 * 1024 * mb)), "5_20gb");
        assert_eq!(disk_free_bucket(Some(50 * 1024 * mb)), "gte_20gb");

        assert_eq!(memory_pressure_bucket(0, 0), "unknown");
        assert_eq!(memory_pressure_bucket(8, 16), "normal");
        assert_eq!(memory_pressure_bucket(2, 16), "elevated");
        assert_eq!(memory_pressure_bucket(1, 16), "high");
        assert_eq!(memory_pressure_bucket(0, 16), "critical");
    }
}

#[cfg(test)]
mod dictation_transport_tests {
    use super::{
        dictation_transport, recording_route, ActiveEngineSelection, DictationCompletionGuard,
    };
    use crate::product_analytics::{
        DeliveryOutcome, DictationOutcome, DictationTransport, EngineKind,
    };

    fn guard_for_test(generation: u64) -> DictationCompletionGuard {
        let mut guard = DictationCompletionGuard::from_snapshot(
            std::time::Instant::now(),
            None,
            recording_route(false, "whisper", "tiny".to_string()),
            false,
            crate::writing::AppCategory::Other,
        );
        guard.generation = generation;
        guard
    }

    #[test]
    fn posted_stage_durations_are_monotonic() {
        let mut guard = guard_for_test(910_001);
        std::thread::sleep(std::time::Duration::from_millis(1));
        guard.text_ready("two words");
        std::thread::sleep(std::time::Duration::from_millis(1));
        guard.landing_permitted();
        std::thread::sleep(std::time::Duration::from_millis(1));
        guard.native_posted();

        let facts = guard.facts.clone();
        let text_to_landing = facts.text_to_landing_ms.unwrap();
        let landing_to_posted = facts.landing_to_posted_ms.unwrap();
        let stop_to_posted = facts.stop_to_posted_ms.unwrap();
        assert!(facts.stop_to_text_ms <= stop_to_posted);
        assert!(text_to_landing <= stop_to_posted);
        assert!(landing_to_posted <= stop_to_posted);
        assert!(facts.stop_to_text_ms + text_to_landing + landing_to_posted <= stop_to_posted);
        assert_eq!(facts.words, 2);
    }

    #[test]
    fn delivery_stages_are_causal() {
        let mut guard = guard_for_test(910_002);
        guard.landing_permitted();
        guard.native_posted();
        assert_eq!(guard.facts.text_to_landing_ms, None);
        assert_eq!(guard.facts.landing_to_posted_ms, None);
        assert_eq!(guard.facts.stop_to_posted_ms, None);
    }

    #[derive(Clone, Copy)]
    enum TerminalPath {
        Delivery(crate::recording::delivery::Delivery),
        Cancelled,
        Dropped,
        Error,
    }

    #[test]
    #[serial_test::serial(analytics_runtime)]
    fn every_terminal_path_emits_exactly_one_completion() {
        use crate::product_analytics::{mock_sink, DictationPaste};
        use crate::recording::delivery::Delivery;

        for (index, (path, expected)) in [
            (
                TerminalPath::Delivery(Delivery::Pasted {
                    posted: true,
                    ms: 1,
                }),
                ("pasted", true),
            ),
            (
                TerminalPath::Delivery(Delivery::Copied { ms: 1 }),
                ("copied", false),
            ),
            (
                TerminalPath::Delivery(Delivery::Pasted {
                    posted: false,
                    ms: 1,
                }),
                ("copied", false),
            ),
            (
                TerminalPath::Delivery(Delivery::NoPermission { ms: 1 }),
                ("copied", false),
            ),
            (TerminalPath::Delivery(Delivery::Held), ("held", false)),
            (
                TerminalPath::Delivery(Delivery::Discarded),
                ("discarded", false),
            ),
            (
                TerminalPath::Delivery(Delivery::PasteFailed { ms: 1 }),
                ("failed", false),
            ),
            (TerminalPath::Cancelled, ("cancelled", false)),
            (TerminalPath::Dropped, ("cancelled", false)),
            (TerminalPath::Error, ("not_attempted", false)),
        ]
        .into_iter()
        .enumerate()
        {
            let (expected, posted) = expected;
            let sink = mock_sink::Sink::start();
            sink.opt_in();
            {
                let generation = 920_000 + index as u64;
                crate::observability::begin(generation);
                let mut guard = guard_for_test(generation);
                guard._trace_lease = crate::observability::pin(generation);
                match path {
                    TerminalPath::Delivery(delivery) => {
                        guard.text_ready("private transcript text that must never be uploaded");
                        guard.landing_permitted();
                        if matches!(delivery, Delivery::Pasted { posted: true, .. }) {
                            guard.native_posted();
                        }
                        guard.facts.delivery_outcome = delivery.analytics_outcome();
                        guard.facts.outcome = match delivery {
                            Delivery::Pasted { .. } | Delivery::Copied { .. } | Delivery::Held => {
                                DictationOutcome::Delivered
                            }
                            Delivery::Discarded => DictationOutcome::Cancelled,
                            _ => DictationOutcome::Failed,
                        };
                        guard.facts.paste = match delivery {
                            Delivery::Pasted { posted: true, .. } => DictationPaste::Succeeded,
                            Delivery::Pasted { posted: false, .. }
                            | Delivery::NoPermission { .. }
                            | Delivery::PasteFailed { .. }
                            | Delivery::PasteUncertain { .. } => DictationPaste::Failed,
                            _ => DictationPaste::Skipped,
                        };
                        guard.delivery(&delivery);
                    }
                    TerminalPath::Cancelled => {
                        guard.facts.outcome = DictationOutcome::Cancelled;
                    }
                    TerminalPath::Dropped => {}
                    TerminalPath::Error => {
                        guard.facts.outcome = DictationOutcome::Failed;
                    }
                }
            }

            let events = sink.drain();
            assert_eq!(events.len(), 1, "terminal path emitted duplicate events");
            let properties = events[0].properties();
            assert_eq!(
                properties["delivery_outcome"],
                serde_json::Value::from(expected)
            );
            assert_eq!(
                properties.contains_key("stop_to_posted_ms"),
                posted,
                "posted stopwatch presence mismatch for {expected}"
            );
            assert_eq!(
                properties.contains_key("landing_to_posted_ms"),
                posted,
                "posting segment presence mismatch for {expected}"
            );
            if posted {
                assert!(properties.contains_key("text_to_landing_ms"));
            }
            assert!(!properties.contains_key("transcript"));
            assert!(!properties.contains_key("text"));
        }
    }

    #[test]
    fn cancelled_drop_settles_delivery_outcome_once() {
        let mut guard = guard_for_test(910_003);
        guard.settle_delivery_outcome();
        assert_eq!(guard.facts.delivery_outcome, DeliveryOutcome::Cancelled);
        guard.facts.delivery_outcome = DeliveryOutcome::Held;
        guard.settle_delivery_outcome();
        assert_eq!(guard.facts.delivery_outcome, DeliveryOutcome::Held);
    }

    #[tokio::test]
    async fn unfinished_task_drops_with_cancelled_outcome() {
        let guard = DictationCompletionGuard::from_snapshot(
            std::time::Instant::now(),
            None,
            recording_route(false, "whisper", "tiny".to_string()),
            false,
            crate::writing::AppCategory::Other,
        );
        let (sent, received) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            sent.send(guard.facts.outcome).unwrap();
            let _guard = guard;
            std::future::pending::<()>().await;
        });
        assert_eq!(received.await.unwrap(), DictationOutcome::Cancelled);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    }

    #[test]
    fn remote_route_is_snapshotted_before_early_exit() {
        assert_eq!(
            recording_route(true, "parakeet", "local-model".to_string()),
            (
                EngineKind::Remote,
                "other".to_string(),
                DictationTransport::Remote
            )
        );
        assert_eq!(
            recording_route(false, "parakeet", "local-model".to_string()),
            (
                EngineKind::Parakeet,
                "local-model".to_string(),
                DictationTransport::Local
            )
        );
    }

    #[test]
    fn soniox_transport_follows_whether_ws_final_supplied_text() {
        let soniox = ActiveEngineSelection::Cloud {
            provider: crate::cloud_stt::CloudProvider::Soniox,
            model_name: "stt-async-v6".to_string(),
        };
        assert_eq!(
            dictation_transport(&soniox, Some(true)),
            DictationTransport::Ws
        );
        assert_eq!(
            dictation_transport(&soniox, Some(false)),
            DictationTransport::RestFallback
        );
        assert_eq!(dictation_transport(&soniox, None), DictationTransport::Rest);
    }
}
