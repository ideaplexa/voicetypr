//! Routing and stop lifecycle for per-app direct voice delivery.

use std::path::PathBuf;

use tauri::{AppHandle, Manager};

use crate::commands::audio::{delivery_aborted, finalize_in_flight_audio, focus_settle_after_hide};
use crate::commands::dictation_telemetry::{DictationCompletionGuard, FailureReason};
use crate::context_capture::Finish;
use crate::outcome::{Outcome, Scope, TranscribeFailed};
use crate::recording::delivery::Delivery;
use crate::recording::storage::CaptureFiles;
use crate::recording::take::TakeId;
use crate::state::app_state::update_recording_state_for;
use crate::writing::{AppDeliveryMode, WritingSettings};
use crate::{AppState, RecordingState};

/// Whether this take's pinned start-time rows route it to a file instead of STT.
pub(crate) fn uses_audio_clip(generation: u64) -> bool {
    if crate::recording::headless::is(generation) || crate::recording::queue::is_command(generation)
    {
        return false;
    }
    let rules = crate::insertion::send::pinned_rules(generation).unwrap_or_default();
    let settings = WritingSettings {
        app_formatting_rules: rules,
        ..WritingSettings::default()
    };
    // Audio delivery never guesses from whatever is focused at stop time. Like
    // Enter, it only follows the destination pinned when the take started.
    let app = crate::writing::take_app(TakeId::new(generation), || None);
    crate::writing::matching_app_formatting_rule(&settings, app.as_ref())
        .is_some_and(|rule| rule.delivery_mode == AppDeliveryMode::AudioClip)
}

/// Best-effort start-time routing from whatever is focused at the press. The
/// delivery decision at stop uses the take's pinned hint instead; this exists
/// so a voice-clip take never starts a live-preview recognizer tap. Preview is
/// best-effort by design, so a rare divergence from the pinned routing only
/// costs one take its live preview, never its transcription.
pub(crate) fn focused_app_uses_audio_clip<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
    let settings = crate::writing::load_writing_settings(app).unwrap_or_default();
    let hint = crate::writing::capture_active_app_context();
    crate::writing::matching_app_formatting_rule(&settings, hint.as_ref())
        .is_some_and(|rule| rule.delivery_mode == AppDeliveryMode::AudioClip)
}

fn finish_idle(app: &AppHandle, generation: u64) {
    update_recording_state_for(
        app,
        Some(TakeId::new(generation)),
        RecordingState::Idle,
        None,
    );
}

fn fail_before_delivery(
    app: &AppHandle,
    generation: u64,
    telemetry: &mut DictationCompletionGuard,
) {
    telemetry.fail(FailureReason::PrepareFailed);
    crate::outcome::present(
        app,
        Scope::take(generation),
        Outcome::TranscribeFailed(TranscribeFailed {
            retry_from_history: false,
        }),
    );
    finish_idle(app, generation);
}

/// Finish an audio-clip take after the recorder has stopped. The branch owning
/// this future never selects an engine, uploads audio, transcribes, or polishes.
pub(crate) async fn finish_stop(
    app: AppHandle,
    generation: u64,
    audio_path: PathBuf,
    ticket: Option<crate::recording::queue::Ticket>,
    capture_files: Option<CaptureFiles>,
    context_finish: Finish,
    mut telemetry: DictationCompletionGuard,
) {
    // Keep the queue ticket, capture lease and unused context alive for exactly
    // the same span as the delivery work, then let their ordinary drops run.
    let _ticket = ticket;
    let _capture_files = capture_files;
    let _context_finish = context_finish;
    telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;

    update_recording_state_for(
        &app,
        Some(TakeId::new(generation)),
        RecordingState::Transcribing,
        None,
    );
    tokio::task::yield_now().await;

    let app_state = app.state::<AppState>();
    if delivery_aborted(app_state.is_take_cancelled(generation), generation) {
        finalize_in_flight_audio(generation, &audio_path);
        finish_idle(&app, generation);
        return;
    }

    let data_dir = match app.path().app_data_dir() {
        Ok(dir) => dir,
        Err(_) => {
            finalize_in_flight_audio(generation, &audio_path);
            fail_before_delivery(&app, generation, &mut telemetry);
            return;
        }
    };
    let encode_input = audio_path.clone();
    let encoded = tokio::task::spawn_blocking(move || {
        crate::insertion::audio_clip::encode(&encode_input, &data_dir)
    })
    .await;
    finalize_in_flight_audio(generation, &audio_path);

    let clip = match encoded {
        Ok(Ok(clip)) => clip,
        Ok(Err(_)) | Err(_) => {
            fail_before_delivery(&app, generation, &mut telemetry);
            return;
        }
    };

    if delivery_aborted(app_state.is_take_cancelled(generation), generation) {
        finish_idle(&app, generation);
        return;
    }

    // The queue's ordered text boundary is also the file boundary: no newer
    // take may land in the target before an older voice clip.
    if !crate::recording::queue::wait_to_land(
        &app,
        generation,
        crate::recording::queue::Landing::Text,
    )
    .await
    {
        finish_idle(&app, generation);
        return;
    }
    telemetry.text_ready("");
    telemetry.landing_permitted();

    let mut pill_hidden = false;
    if !crate::recording::headless::is(generation)
        && crate::commands::audio::should_hide_pill(&app).await
        && !crate::commands::pill_feedback::keep_visible_for_terminal(&app)
    {
        if let Some(window_manager) = app_state.get_window_manager() {
            match window_manager.hide_pill_window().await {
                Ok(hidden) => pill_hidden = hidden,
                Err(error) => log::error!("Failed to hide pill window: {}", error),
            }
        }
    }
    if let Some(settle) = focus_settle_after_hide(pill_hidden) {
        tokio::time::sleep(settle).await;
    }

    if delivery_aborted(app_state.is_take_cancelled(generation), generation) {
        finish_idle(&app, generation);
        return;
    }

    telemetry.delivery_started();
    let send_request = crate::insertion::send::for_take(generation);
    let result = crate::recording::delivery::deliver_audio_clip(
        &app,
        generation,
        clip.path().to_path_buf(),
        send_request,
        &mut telemetry,
    )
    .await;
    if result.file_referenced {
        clip.keep_for_clipboard();
    }
    telemetry.facts.delivery_outcome = result.delivery.analytics_outcome();
    match result.delivery {
        Delivery::Pasted { .. } | Delivery::Copied { .. } => {
            telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Delivered;
        }
        Delivery::Discarded => {
            telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Cancelled;
        }
        _ => {
            telemetry.facts.outcome = crate::product_analytics::DictationOutcome::Failed;
            crate::telemetry::capture_error(
                "paste_failed",
                crate::telemetry::ErrorContext {
                    generation: Some(generation),
                    ..Default::default()
                },
            );
        }
    }
    finish_idle(&app, generation);
}

#[cfg(test)]
mod tests {
    use crate::ai::prompts::EnhancementPreset;
    use crate::writing::{AppDeliveryMode, AppFormattingRule, ContextHint, WritingSettings};

    fn rule(app: &str, delivery_mode: AppDeliveryMode) -> AppFormattingRule {
        AppFormattingRule {
            app_name: app.into(),
            preset: EnhancementPreset::PersonalDictation,
            enabled: true,
            press_enter: false,
            delivery_mode,
        }
    }

    #[test]
    fn audio_mode_uses_the_same_case_insensitive_substring_rule_match_as_styles() {
        let settings = WritingSettings {
            app_formatting_rules: vec![rule("slack", AppDeliveryMode::AudioClip)],
            ..WritingSettings::default()
        };
        let app = ContextHint {
            app_name: Some("Slack".into()),
            ..Default::default()
        };
        let matched = crate::writing::matching_app_formatting_rule(&settings, Some(&app));
        assert_eq!(
            matched.map(|rule| rule.delivery_mode),
            Some(AppDeliveryMode::AudioClip)
        );
    }

    #[test]
    fn disabled_or_text_rules_do_not_route_to_audio() {
        for rule in [
            AppFormattingRule {
                enabled: false,
                ..rule("slack", AppDeliveryMode::AudioClip)
            },
            rule("slack", AppDeliveryMode::Text),
        ] {
            let settings = WritingSettings {
                app_formatting_rules: vec![rule],
                ..WritingSettings::default()
            };
            let app = ContextHint {
                app_name: Some("Slack".into()),
                ..Default::default()
            };
            assert!(
                crate::writing::matching_app_formatting_rule(&settings, Some(&app))
                    .is_none_or(|rule| rule.delivery_mode == AppDeliveryMode::Text)
            );
        }
    }
}
