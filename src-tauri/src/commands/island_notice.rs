//! Closed, content-free notice kinds. Only `crate::outcome` sends them.
use serde::Serialize;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    Finishing,
    SwappedToUnpolished,
    VoiceEditUndone,
    SwapNothingToUndo,
    SwapExpired,
    SwapTypedSince,
    SwapFocusChanged,
    SwapTerminal,
    SwapCantVerify,
    SwapSecureInput,
    SwapNotWatching,
    SwapBusy,
    SwapUncertainWrite,
    PolishOn,
    PolishOff,
    PolishSetup,
    ShortcutsRetired,
    LongSilence,
    SilenceStopped,
    SilenceDiscarded,
    RecordingFailed,
    CopyFailed,
    PasteFailed,
    PasteUncertainHistory,
    PasteUncertainUnsaved,
    TextLost,
    TranscriptionFailed,
    HistoryRetry,
    ShortcutThrottled,
    NoSpeech,
    NothingInHistory,
    CopyLastFailed,
    PasteLastFailed,
    PasteLastCopied,
    CancelFailed,
    PolishToggleFailed,
    OpenDashboardFailed,
    // macOS-only, kept everywhere so the island event contract is the same.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    SecureInput,
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_notice_keeps_its_original_generation() {
        let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let app = tauri::test::mock_app();
        let a = crate::commands::audio::begin_recording_generation();
        crate::observability::begin(a);
        let _lease = crate::observability::pin(a);
        let id = crate::observability::trace_id(a).unwrap();
        let b = crate::commands::audio::begin_recording_generation();
        crate::observability::begin(b);
        crate::product_analytics::take_test_captures();
        crate::outcome::present(
            app.handle(),
            crate::outcome::Scope::take(a),
            crate::outcome::Outcome::Delivered(crate::outcome::Delivered::CopyFailed {
                in_history: true,
            }),
        );
        let events = crate::product_analytics::take_test_captures();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].1, a);
        assert_eq!(events[0].2.as_deref(), Some(id.as_str()));
    }
    macro_rules! notice_contract {
        ($name:ident, $variant:ident, $wire:literal) => {
            #[test]
            fn $name() {
                let payload = serde_json::json!({"kind":NoticeKind::$variant});
                assert_eq!(payload, serde_json::json!({"kind":$wire}));
                assert_eq!(payload.as_object().unwrap().len(),1);
            }
        };
    }
    notice_contract!(finishing, Finishing, "finishing");
    notice_contract!(voice_edit_undone, VoiceEditUndone, "voice_edit_undone");
    notice_contract!(polish_on, PolishOn, "polish_on");
    notice_contract!(polish_off, PolishOff, "polish_off");
    notice_contract!(polish_setup, PolishSetup, "polish_setup");
    notice_contract!(shortcuts_retired, ShortcutsRetired, "shortcuts_retired");
    notice_contract!(long_silence, LongSilence, "long_silence");
    notice_contract!(silence_stopped, SilenceStopped, "silence_stopped");
    notice_contract!(silence_discarded, SilenceDiscarded, "silence_discarded");
    notice_contract!(recording_failed, RecordingFailed, "recording_failed");
    notice_contract!(copy_failed, CopyFailed, "copy_failed");
    notice_contract!(paste_failed, PasteFailed, "paste_failed");
    notice_contract!(text_lost, TextLost, "text_lost");
    notice_contract!(
        transcription_failed,
        TranscriptionFailed,
        "transcription_failed"
    );
    notice_contract!(history_retry, HistoryRetry, "history_retry");
    notice_contract!(shortcut_throttled, ShortcutThrottled, "shortcut_throttled");
    notice_contract!(no_speech, NoSpeech, "no_speech");
    notice_contract!(nothing_in_history, NothingInHistory, "nothing_in_history");
    notice_contract!(copy_last_failed, CopyLastFailed, "copy_last_failed");
    notice_contract!(paste_last_failed, PasteLastFailed, "paste_last_failed");
    notice_contract!(paste_last_copied, PasteLastCopied, "paste_last_copied");
    notice_contract!(cancel_failed, CancelFailed, "cancel_failed");
    notice_contract!(
        polish_toggle_failed,
        PolishToggleFailed,
        "polish_toggle_failed"
    );
    notice_contract!(
        open_dashboard_failed,
        OpenDashboardFailed,
        "open_dashboard_failed"
    );
}
