use super::labs::{
    checked_prompt, complete_once, dispatch, local_selected, Attempt, Reason, Selection, BUDGET,
    LOAD_CEILING,
};
use crate::ai::output_guard::OutputGuardReason;
use crate::ai::prompts::EnhancementPreset::{CleanDictation, Message};
use crate::commands::license::{CachedLicense, RuntimeLicenseCache};
use crate::license::types::{LicenseState, LicenseStatus};
use std::cell::{Cell, RefCell};
use std::time::Duration;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;

const INPUT: &str = "hello there";
const CLEAN: &str = "Hello there.";

fn selection(
    flag: bool,
    beta: bool,
    desktop: bool,
    byok: bool,
    builtin: bool,
    preset: crate::ai::prompts::EnhancementPreset,
    translate: bool,
) -> bool {
    local_selected(Selection {
        flag,
        beta,
        desktop,
        byok,
        builtin,
        preset,
        translate,
        keep_words: false,
    })
}

#[test]
fn local_polish_labs_off_leaves_provider_selection_unchanged() {
    assert!(!selection(
        false,
        true,
        true,
        false,
        true,
        CleanDictation,
        false
    ));
    assert!(!selection(
        true,
        false,
        true,
        false,
        true,
        CleanDictation,
        false
    ));
    assert!(!selection(true, true, true, false, true, Message, false));
    assert!(!selection(
        true,
        true,
        true,
        false,
        true,
        CleanDictation,
        true
    ));
    assert!(selection(
        true,
        true,
        true,
        false,
        true,
        CleanDictation,
        false
    ));
    assert!(!local_selected(Selection {
        flag: true,
        beta: true,
        desktop: true,
        byok: false,
        builtin: true,
        preset: CleanDictation,
        translate: false,
        keep_words: true,
    }));
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = tauri_plugin_store::StoreBuilder::new(app.handle(), dir.path().join("settings"))
        .build()
        .unwrap();
    let mut snapshot =
        serde_json::to_value(crate::commands::settings::Settings::default()).unwrap();
    snapshot.as_object_mut().unwrap().remove(super::labs::FLAG);
    let older: crate::commands::settings::Settings = serde_json::from_value(snapshot).unwrap();
    assert_eq!(older.labs_local_polish_enabled, None);
    super::labs::save_flag(&store, older.labs_local_polish_enabled);
    assert_eq!(store.get(super::labs::FLAG), None);
    super::labs::save_flag(&store, Some(true));
    super::labs::save_flag(&store, older.labs_local_polish_enabled);
    assert_eq!(store.get(super::labs::FLAG), Some(serde_json::json!(true)));
}

#[tokio::test]
async fn local_polish_cannot_replace_an_unavailable_hosted_provider() {
    for status in [
        LicenseState::None,
        LicenseState::Expired,
        LicenseState::Trial,
        LicenseState::Licensed,
    ] {
        let cached = RuntimeLicenseCache::Ready(CachedLicense::new(LicenseStatus {
            status,
            trial_days_left: None,
            license_type: None,
            expires_at: None,
            verification_state: None,
            verification_expires_at: None,
        }));
        let builtin = crate::ai::builtin::eligible(true, false, &cached);
        assert!(!selection(
            true,
            true,
            true,
            false,
            builtin,
            CleanDictation,
            false
        ));
    }
    super::labs::worker_test::missing_or_invalid_weights().await;
}

#[test]
fn local_polish_never_replaces_byok_or_onboarding_try() {
    assert!(selection(
        true,
        true,
        true,
        false,
        true,
        CleanDictation,
        false
    ));
    assert!(!selection(
        true,
        true,
        true,
        true,
        true,
        CleanDictation,
        false
    ));
    assert!(!selection(
        true,
        true,
        false,
        false,
        true,
        CleanDictation,
        false
    ));
}

#[tokio::test(start_paused = true)]
async fn local_polish_selected_failure_does_not_send_text_to_hosted() {
    let cancel = CancellationToken::new();
    for (reason, code) in [
        (Reason::Missing, "model_missing"),
        (Reason::Repairing, "model_repairing"),
        (Reason::Unsupported, "unsupported"),
        (Reason::Corrupt, "verification_failed"),
        (Reason::Busy, "busy"),
        (Reason::Crash, "helper_failed"),
        (Reason::BadReply, "bad_reply"),
        (Reason::Denied, "cancelled"),
        (Reason::InputLimit, "input_limit"),
    ] {
        let lines = RefCell::new(Vec::new());
        let result = dispatch(
            true,
            INPUT,
            |input| async {
                complete_once(input, &cancel, |_, _| async { Err(reason) })
                    .await
                    .report(|line| lines.borrow_mut().push(line))
            },
            |_| async { panic!("a selected take must not send text to the configured provider") },
        )
        .await;
        assert_eq!(result, Err(reason));
        assert_eq!(
            result.unwrap_or_else(|_| crate::ai::polish::raw_fallback(INPUT)),
            INPUT
        );
        assert_eq!(
            *lines.borrow(),
            [format!("route=local outcome={code} added_ms=0 cold=false")]
        );
    }
    let attempt = complete_once(INPUT, &cancel, |_, phase| async move {
        phase.requesting();
        sleep(Duration::from_secs(30)).await;
        Ok(CLEAN.into())
    })
    .await;
    assert_eq!(attempt.result(), Err(Reason::Timeout));
    assert_eq!(
        attempt.counter(),
        "route=local outcome=timeout added_ms=3000 cold=false"
    );
}

#[tokio::test]
async fn local_polish_long_run_skips_before_spawn_and_keeps_raw() {
    let input = vec!["word"; 61].join(" ");
    let called = Cell::new(false);
    let attempt = complete_once(&input, &CancellationToken::new(), |_, _| async {
        called.set(true);
        Ok(CLEAN.into())
    })
    .await;
    assert!(!called.get());
    assert_eq!(
        attempt.result(),
        Err(Reason::Guard(OutputGuardReason::LongUnpunctuated))
    );
    assert_eq!(attempt.result().unwrap_or(&input), input);
    let pairs: Vec<[String; 2]> =
        serde_json::from_str(include_str!("labs/boundaries.json")).unwrap();
    for [input, output] in pairs {
        let reply = output.clone();
        let attempt = complete_once(&input, &CancellationToken::new(), |_, _| async {
            Ok(reply)
        })
        .await;
        let mut chars = input.chars();
        let first_capital: String = chars
            .next()
            .map(|first| first.to_uppercase().chain(chars).collect())
            .unwrap_or_default();
        let kept = attempt.result().unwrap_or(&input);
        assert_ne!(kept, output);
        assert!(kept == input || kept == first_capital, "{kept}");
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn local_polish_output_pastes_once() {
    use crate::commands::audio::{begin_recording_generation, persist_if_current};
    let _guard = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let state = crate::AppState::new();
    let token = CancellationToken::new();
    let mut delivered = Vec::new();
    for (result, expected) in [(Ok(CLEAN.to_owned()), CLEAN), (Err(Reason::Busy), INPUT)] {
        let take = begin_recording_generation();
        let text = complete_once(INPUT, &token, |_, _| async { result })
            .await
            .report(|_| {})
            .unwrap_or_else(|_| crate::ai::polish::raw_fallback(INPUT));
        assert_eq!(text, expected);
        assert!(persist_if_current(&state, take, || delivered.push(text)).is_some());
    }
    let take = begin_recording_generation();
    token.cancel();
    state.request_cancellation();
    assert_eq!(
        complete_once(INPUT, &token, |_, _| async { Ok(CLEAN.into()) })
            .await
            .result(),
        Err(Reason::Denied)
    );
    assert!(persist_if_current(&state, take, || delivered.push(INPUT.into())).is_none());
    assert_eq!(delivered, [CLEAN, INPUT]);
}

#[tokio::test]
async fn g2_labs_delivery_uses_projection_only_when_flag_on() {
    const RAW: &str = "We met Nina Maria Weber at the station";
    const REPLY: &str = "We met Nina, Maria, Weber at the station.";
    for flag in [true, false] {
        let selected = selection(flag, true, true, false, true, CleanDictation, false);
        let text = dispatch(
            selected,
            RAW,
            |input| async move {
                complete_once(input, &CancellationToken::new(), |_, _| async {
                    Ok(REPLY.to_owned())
                })
                .await
                .report(|_| {})
                .unwrap_or_else(|_| input.to_owned())
            },
            |_| async { REPLY.to_owned() },
        )
        .await;
        let expected = if flag {
            "We met Nina Maria Weber at the station."
        } else {
            REPLY
        };
        assert_eq!(text, expected);
    }
}

#[tokio::test]
async fn local_polish_worker_holds_verified_lease_until_reaped() {
    super::labs::worker_test::lease_through_idle_and_reap().await;
}

#[test]
fn local_polish_embedded_prompt_must_match_manifest() {
    let bytes = include_bytes!("../../models/local-polish/prompt.txt");
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../../models/local-polish/artifact.json")).unwrap();
    let digest = manifest["prompt_sha256"].as_str().unwrap();
    assert_eq!(checked_prompt(bytes, digest).unwrap().as_bytes(), bytes);
    let mut changed = *bytes;
    changed[0] ^= 1;
    assert_eq!(checked_prompt(&changed, digest), Err(Reason::Corrupt));
}

#[tokio::test(start_paused = true)]
async fn local_polish_cold_start_past_deadline_returns_raw_and_keeps_helper_warming() {
    assert_eq!(BUDGET, Duration::from_secs(3));
    assert_eq!(LOAD_CEILING, Duration::from_secs(60));
    let result: Attempt = super::labs::worker_test::slow_cold_then_warm().await;
    assert_eq!(result.result().unwrap_or(INPUT), INPUT);
    assert_eq!(
        result.counter(),
        "route=local outcome=warming added_ms=3000 cold=true"
    );
}
