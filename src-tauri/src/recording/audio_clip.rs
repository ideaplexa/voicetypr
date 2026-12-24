//! Routing and stop lifecycle for per-app direct voice delivery.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use tauri::{AppHandle, Manager};

use crate::commands::audio::{delivery_aborted, finalize_in_flight_audio, focus_settle_after_hide};
use crate::commands::dictation_telemetry::{DictationCompletionGuard, FailureReason};
use crate::context_capture::Finish;
use crate::outcome::{Outcome, Scope, TranscribeFailed};
use crate::recording::delivery::Delivery;
use crate::recording::storage::CaptureFiles;
use crate::recording::take::TakeId;
use crate::state::app_state::update_recording_state_for;
use crate::writing::{AppDeliveryMode, ContextHint, WritingSettings};
use crate::{AppState, RecordingState};

/// Generation-pinned delivery decision computed once before any stream factory
/// or recognizer starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeliveryDecision {
    /// Normal dictation: transcribe and deliver text.
    Text,
    /// Direct voice delivery: skip all speech recognition and paste the clip.
    AudioClip,
    /// At least one AudioClip rule is enabled, but the foreground app could not
    /// be identified when the take started. Fail closed without transcribing or
    /// uploading audio to any recognizer.
    AudioClipUnknown,
}

impl DeliveryDecision {
    /// Whether all streaming taps, realtime cloud streams (Soniox/Deepgram),
    /// LAN streams, and eager finalizers must stay off for this take.
    pub(crate) fn suppresses_recognition(self) -> bool {
        !matches!(self, Self::Text)
    }
}

const MAX_PINNED_DECISIONS: usize = 64;
static PINNED_DECISIONS: LazyLock<Mutex<BTreeMap<u64, DeliveryDecision>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn enabled_desktop_rules(
    settings: &WritingSettings,
) -> impl Iterator<Item = &crate::writing::AppFormattingRule> {
    settings.app_formatting_rules.iter().filter(|rule| {
        rule.enabled && crate::writing::app_rules::domain_target(&rule.app_name).is_none()
    })
}

fn desktop_audio_clip_rules(
    settings: &WritingSettings,
) -> impl Iterator<Item = &crate::writing::AppFormattingRule> {
    enabled_desktop_rules(settings).filter(|rule| rule.delivery_mode == AppDeliveryMode::AudioClip)
}

fn decide_from(settings: &WritingSettings, hint: Option<&ContextHint>) -> DeliveryDecision {
    if desktop_audio_clip_rules(settings).next().is_none() {
        return DeliveryDecision::Text;
    }
    let Some(hint) = hint else {
        return DeliveryDecision::AudioClipUnknown;
    };
    if crate::writing::app_rules::strongest_rule(enabled_desktop_rules(settings), hint)
        .is_some_and(|(rule, _)| rule.delivery_mode == AppDeliveryMode::AudioClip)
    {
        DeliveryDecision::AudioClip
    } else {
        DeliveryDecision::Text
    }
}

/// Pin the take's authoritative delivery decision at start time, before any
/// streaming tap, realtime cloud socket (Soniox/Deepgram), or eager recognizer
/// is constructed.
pub(crate) fn pin_decision<R: tauri::Runtime>(
    app: &AppHandle<R>,
    generation: u64,
) -> DeliveryDecision {
    let decision = if crate::recording::headless::is(generation)
        || crate::recording::queue::is_command(generation)
    {
        DeliveryDecision::Text
    } else {
        let settings = crate::writing::load_writing_settings(app).unwrap_or_default();
        if desktop_audio_clip_rules(&settings).next().is_none() {
            DeliveryDecision::Text
        } else {
            let hint = crate::writing::capture_active_app_context();
            decide_from(&settings, hint.as_ref())
        }
    };
    if let Ok(mut map) = PINNED_DECISIONS.lock() {
        map.insert(generation, decision);
        while map.len() > MAX_PINNED_DECISIONS {
            let Some(&oldest) = map.keys().next() else {
                break;
            };
            map.remove(&oldest);
        }
    }
    decision
}

fn pinned_decision(generation: u64) -> Option<DeliveryDecision> {
    PINNED_DECISIONS
        .lock()
        .ok()
        .and_then(|map| map.get(&generation).copied())
}

fn take_pinned_decision(generation: u64) -> Option<DeliveryDecision> {
    PINNED_DECISIONS
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&generation))
}

/// Whether this take's pinned start-time decision routes it away from STT
/// (either to direct audio-clip delivery or fail-closed abort when an
/// AudioClip rule is active but the foreground app could not be identified).
pub(crate) fn uses_audio_clip(generation: u64) -> bool {
    if crate::recording::headless::is(generation) || crate::recording::queue::is_command(generation)
    {
        return false;
    }
    if let Some(decision) = pinned_decision(generation) {
        return decision.suppresses_recognition();
    }
    let rules = crate::insertion::send::pinned_rules(generation).unwrap_or_default();
    let settings = WritingSettings {
        app_formatting_rules: rules,
        ..WritingSettings::default()
    };
    let app = crate::writing::take_app(TakeId::new(generation), || None);
    decide_from(&settings, app.as_ref()).suppresses_recognition()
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

    let decision = take_pinned_decision(generation);
    if decision == Some(DeliveryDecision::AudioClipUnknown) {
        finalize_in_flight_audio(generation, &audio_path);
        fail_before_delivery(&app, generation, &mut telemetry);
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
        clip,
        send_request,
        &mut telemetry,
    )
    .await;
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
            style_mode: None,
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

    #[test]
    fn missing_app_hint_fails_closed_when_an_audio_clip_rule_is_enabled() {
        let with_clip = WritingSettings {
            app_formatting_rules: vec![rule("slack", AppDeliveryMode::AudioClip)],
            ..WritingSettings::default()
        };
        let decision = super::decide_from(&with_clip, None);
        assert_eq!(decision, super::DeliveryDecision::AudioClipUnknown);
        assert!(decision.suppresses_recognition());

        let with_non_matching_app = ContextHint {
            app_name: Some("Notes".into()),
            ..Default::default()
        };
        assert_eq!(
            super::decide_from(&with_clip, Some(&with_non_matching_app)),
            super::DeliveryDecision::Text
        );

        let text_only = WritingSettings {
            app_formatting_rules: vec![rule("slack", AppDeliveryMode::Text)],
            ..WritingSettings::default()
        };
        assert_eq!(
            super::decide_from(&text_only, None),
            super::DeliveryDecision::Text
        );
    }

    #[test]
    fn website_domain_rules_never_route_or_override_audio_clip_delivery() {
        let browser = ContextHint {
            app_name: Some("Google Chrome".into()),
            browser_host: Some("chatgpt.com".into()),
            ..Default::default()
        };
        let domain_only = WritingSettings {
            app_formatting_rules: vec![rule("chatgpt.com", AppDeliveryMode::AudioClip)],
            ..WritingSettings::default()
        };
        assert_eq!(
            super::decide_from(&domain_only, Some(&browser)),
            super::DeliveryDecision::Text
        );
        assert_eq!(
            super::decide_from(&domain_only, None),
            super::DeliveryDecision::Text
        );

        let browser_wide = WritingSettings {
            app_formatting_rules: vec![
                rule("Google Chrome", AppDeliveryMode::AudioClip),
                rule("chatgpt.com", AppDeliveryMode::Text),
            ],
            ..WritingSettings::default()
        };
        assert_eq!(
            super::decide_from(&browser_wide, Some(&browser)),
            super::DeliveryDecision::AudioClip
        );
    }

    #[test]
    fn more_specific_desktop_text_rule_overrides_broader_audio_clip_rule() {
        let settings = WritingSettings {
            app_formatting_rules: vec![
                rule("Google", AppDeliveryMode::AudioClip),
                rule("Google Chrome", AppDeliveryMode::Text),
            ],
            ..WritingSettings::default()
        };
        let chrome = ContextHint {
            app_name: Some("Google Chrome".into()),
            ..Default::default()
        };
        let docs = ContextHint {
            app_name: Some("Google Docs".into()),
            ..Default::default()
        };
        assert_eq!(
            super::decide_from(&settings, Some(&chrome)),
            super::DeliveryDecision::Text
        );
        assert_eq!(
            super::decide_from(&settings, Some(&docs)),
            super::DeliveryDecision::AudioClip
        );
    }

    #[test]
    fn audio_start_gates_soniox_realtime_and_factories_on_audio_clip() {
        let source = include_str!("../commands/audio_start.rs");
        assert!(
            source.contains("let realtime = !setup.preview.audio_clip"),
            "Soniox realtime override must be gated off for audio-clip takes"
        );
        assert!(
            source.contains("let factory = if setup.preview.audio_clip"),
            "All streaming factories must be suppressed for audio-clip takes"
        );
        assert!(
            source.contains("let eager = (!setup.preview.audio_clip"),
            "Eager finalizer must be suppressed for audio-clip takes"
        );
    }
}
