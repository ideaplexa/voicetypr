use std::time::Instant;

use super::{
    failure, os_error, stage, stage_since, DictationCompletionGuard, DictationRoute, FailureReason,
    OsError, Stage, TakeResult,
};

impl DictationCompletionGuard {
    pub(super) fn from_snapshot(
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

    pub(super) fn settle_delivery_outcome(&mut self) {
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
    pub(super) fn confirm_delivered_for_harness(&mut self) {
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
            Delivery::NothingToInsert => (
                DictationOutcome::Empty,
                DictationPaste::Skipped,
                // `history_saved` settles it: History only, or lost.
                TakeResult::Incomplete,
                None,
            ),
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

    pub(super) fn settle_trace(&self) {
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
