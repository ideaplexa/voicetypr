//! Precedence, isolation, and privacy tests for browser tab site awareness.

use crate::ai::prompts::EnhancementPreset;
use crate::commands::settings::FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT;
use crate::insertion::agent_note::{self, NotePlan};
use crate::insertion::send::{self, SendRequest};
use crate::recording::queue;
use crate::recording::take::TakeId;
use crate::writing::pipeline::{app_and_config, PipelineConfigInputs};
use crate::writing::{
    category_label, category_prompt_hint, classify, AgentNote, AppCategory, AppFormattingRule,
    ContextHint, PipelineAiState, WritingResult, WritingSettings, WritingStageTimings,
};

fn lifecycle() -> std::sync::MutexGuard<'static, ()> {
    crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn inputs(global_preset: EnhancementPreset) -> PipelineConfigInputs {
    PipelineConfigInputs {
        global_preset,
        final_text_language: FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.into(),
        ai_state: PipelineAiState {
            stored_ai_enabled: true,
            has_model_and_key: true,
            builtin_polish: false,
            local_light_ready: false,
        },
    }
}

fn start_browser_take(
    hint: ContextHint,
    is_browser: bool,
    site_category: Option<AppCategory>,
) -> TakeId {
    let take = queue::test_take();
    queue::set_hint(take.generation(), hint);
    queue::set_browser_destination(take.generation(), is_browser, false);
    if is_browser {
        queue::set_site_category(take.generation(), site_category);
    }
    take
}

fn chrome_hint() -> ContextHint {
    ContextHint {
        app_name: Some("Google Chrome".into()),
        process_path: Some("/Applications/Google Chrome.app".into()),
        ..Default::default()
    }
}

fn aside_hint() -> ContextHint {
    ContextHint {
        app_name: Some("Aside".into()),
        process_path: Some("/Applications/Aside.app".into()),
        ..Default::default()
    }
}

#[test]
fn explicit_browser_formatting_rule_overrides_site_category_and_suppresses_nudge() {
    let _guard = lifecycle();
    let take = start_browser_take(chrome_hint(), true, Some(AppCategory::Email));
    let settings = WritingSettings {
        app_formatting_rules: vec![AppFormattingRule {
            delivery_mode: crate::writing::AppDeliveryMode::Text,
            app_name: "chrome".into(),
            preset: EnhancementPreset::Writing,
            style_mode: None,
            enabled: true,
            press_enter: false,
        }],
        ..Default::default()
    };

    let (_hint, config) = app_and_config(
        Some(take),
        || None,
        &settings,
        inputs(EnhancementPreset::CleanDictation),
    );
    assert_eq!(config.preset, EnhancementPreset::Writing);
    assert_eq!(
        config.category_hint, None,
        "explicit browser rule must suppress automatic site category nudge"
    );
    assert_eq!(config.physical_category_hint, None);
    assert!(!config.site_pending);
}

#[test]
fn ephemeral_browser_hosts_drive_specific_rules_and_notes_without_serializing() {
    let _guard = lifecycle();
    let take = start_browser_take(chrome_hint(), true, Some(AppCategory::Email));
    queue::set_browser_site(
        take.generation(),
        &crate::writing::browser_site::BrowserSite {
            host: "mail.google.com".into(),
            category: Some(AppCategory::Email),
        },
    );
    let rule = |app_name: &str, preset: EnhancementPreset| AppFormattingRule {
        delivery_mode: crate::writing::AppDeliveryMode::Text,
        app_name: app_name.into(),
        preset,
        style_mode: None,
        enabled: true,
        press_enter: false,
    };
    let settings = WritingSettings {
        app_formatting_rules: vec![
            rule("Chrome", EnhancementPreset::Writing),
            rule("google.com", EnhancementPreset::Message),
            rule("mail.google.com", EnhancementPreset::Code),
        ],
        ..Default::default()
    };

    let (resolved_hint, config) = app_and_config(
        Some(take),
        || None,
        &settings,
        inputs(EnhancementPreset::CleanDictation),
    );
    let resolved_hint = resolved_hint.expect("pinned browser hint");
    assert_eq!(config.preset, EnhancementPreset::Code);
    assert_eq!(
        resolved_hint.browser_host.as_deref(),
        Some("mail.google.com")
    );

    let serialized = serde_json::to_value(&resolved_hint).unwrap();
    assert!(serialized.get("browser_host").is_none());
    assert!(serialized.get("window_title").is_none());

    let note = AgentNote {
        enabled: true,
        line: "Dictated".into(),
        use_default_ai_apps: false,
        targets: vec!["mail.google.com".into()],
        ..AgentNote::default()
    };
    assert_eq!(
        agent_note::plan_for_test(&note, true, &resolved_hint),
        NotePlan::Add {
            app: "google chrome".into(),
            session: "site:mail.google.com".into(),
            line: "Dictated".into(),
            every_dictation: false,
            matched_domain: Some("mail.google.com".into()),
        }
    );
}

#[test]
fn browser_ai_site_shapes_polish_prompt_without_changing_physical_category_send_note_history_or_telemetry(
) {
    let _guard = lifecycle();
    let hint = chrome_hint();
    let take = start_browser_take(hint.clone(), true, Some(AppCategory::AiApps));
    let settings = WritingSettings::default();

    let (resolved_hint, config) = app_and_config(
        Some(take),
        || None,
        &settings,
        inputs(EnhancementPreset::CleanDictation),
    );
    let mut resolved_hint = resolved_hint.expect("pinned hint");
    // Mirror pipeline.rs stamping of History badge category.
    resolved_hint.category = config.physical_category_hint;

    // 1. Polish prompt gets AiApps guidance.
    assert_eq!(config.category_hint, Some(AppCategory::AiApps));
    let prompt_nudge = category_prompt_hint(config.category_hint.unwrap()).unwrap();
    assert!(
        prompt_nudge.contains("AI assistant"),
        "expected AiApps prompt hint, got: {prompt_nudge}"
    );
    assert_eq!(category_label(config.category_hint.unwrap()), "AI apps");

    // 2. Physical classify() stays Browser for telemetry & delivery.
    assert_eq!(classify(&resolved_hint), AppCategory::Browser);
    assert_eq!(config.physical_category_hint, Some(AppCategory::Browser));
    assert_eq!(resolved_hint.category, Some(AppCategory::Browser));

    // 3. History serialization retains physical Browser, never site_category or URL.
    let wr = WritingResult {
        raw_text: "hello".into(),
        final_text: "Hello.".into(),
        output_language: "en".into(),
        mode: config.preset,
        ai_applied: true,
        applied_operations: vec![],
        warnings: vec![],
        context_hint: Some(resolved_hint.clone()),
        stage_timings: WritingStageTimings::default(),
        usage_hits: vec![],
        pre_polish_text: None,
        pre_edit_text: None,
        polish_enabled: true,
        ai_execution: None,
        ai_error: None,
        polish_fallback_reason: None,
    };
    let serialized = serde_json::to_value(&wr).unwrap();
    assert_eq!(serialized["context_hint"]["category"], "browser");
    assert!(serialized["context_hint"].get("site_category").is_none());
    assert!(serialized["context_hint"].get("window_title").is_none());
    assert!(serialized["context_hint"].get("browser_host").is_none());

    // 4. insertion::agent_note does not match without the ephemeral verified host.
    let agent_note = AgentNote {
        enabled: true,
        line: "Dictated".into(),
        ..AgentNote::default()
    };
    assert_eq!(
        agent_note::plan_for_test(&agent_note, false, &resolved_hint),
        NotePlan::Nothing
    );

    // 5. insertion::send uses physical classify() only: even if site_category were Terminal,
    // send.rs must NOT refuse Chrome as a Terminal.
    let terminal_site_take = start_browser_take(chrome_hint(), true, Some(AppCategory::Terminal));
    send::mark_send_take(terminal_site_take.generation());
    assert_eq!(
        send::for_take(terminal_site_take.generation()),
        SendRequest::Enter {
            app_name: "Google Chrome".into(),
            matched_domain: None
        }
    );
    assert!(!send::app_wants_enter(&settings, Some(&resolved_hint)));
}

#[test]
fn aside_verified_browser_defaults_to_neutral_browser_when_site_unknown() {
    let _guard = lifecycle();
    let take = start_browser_take(aside_hint(), true, None);
    let settings = WritingSettings::default();

    let (resolved_hint, config) = app_and_config(
        Some(take),
        || None,
        &settings,
        inputs(EnhancementPreset::CleanDictation),
    );
    let resolved_hint = resolved_hint.unwrap();

    // Polish must receive neutral Browser (no wrong AiApps nudge on non-AI tabs).
    assert_eq!(config.category_hint, Some(AppCategory::Browser));
    assert!(category_prompt_hint(config.category_hint.unwrap()).is_none());

    // Physical classify() remains unchanged for Aside.
    assert_eq!(classify(&resolved_hint), AppCategory::AiApps);
    assert_eq!(config.physical_category_hint, Some(AppCategory::AiApps));

    // When Aside visits an Email site, Polish receives Email.
    let email_take = start_browser_take(aside_hint(), true, Some(AppCategory::Email));
    let (_h, email_config) = app_and_config(
        Some(email_take),
        || None,
        &settings,
        inputs(EnhancementPreset::CleanDictation),
    );
    assert_eq!(email_config.category_hint, Some(AppCategory::Email));
}

#[test]
#[serial_test::serial(headless_arm)]
fn headless_and_file_jobs_never_read_browser_site_category() {
    let _guard = lifecycle();
    let take = start_browser_take(chrome_hint(), true, Some(AppCategory::Email));

    // File job (take = None) never reads any queue browser state.
    let (file_app, file_config) = app_and_config(
        None,
        || panic!("file job must not inspect front app"),
        &WritingSettings::default(),
        inputs(EnhancementPreset::CleanDictation),
    );
    assert_eq!(file_app, None);
    assert_eq!(file_config.category_hint, None);

    // Headless take ignores pinned hint and browser site state.
    let feed = crate::audio::file_feed::FileFeed::new(vec![0.0; 160]);
    let armed = crate::recording::headless::arm(crate::recording::headless::Spec {
        feed,
        engine: None,
        model: None,
        stall_ms: None,
        faults: crate::recording::headless::Faults::default(),
        persist: false,
    })
    .expect("headless arm");
    crate::recording::headless::bind(take.generation());
    let (headless_app, headless_config) = app_and_config(
        Some(take),
        || panic!("headless take must not inspect front app"),
        &WritingSettings::default(),
        inputs(EnhancementPreset::CleanDictation),
    );
    assert_eq!(headless_app, None);
    assert_eq!(headless_config.category_hint, None);
    let _ = crate::recording::headless::finish(take.generation());
    drop(armed);
}

#[test]
fn pending_initial_hint_keeps_site_pending_true_for_warmup() {
    let _guard = lifecycle();
    let take = crate::recording::queue::test_take();
    crate::recording::queue::set_hint_capture_pending(take.generation(), true);

    let (_app, config) = app_and_config(
        Some(take),
        || None,
        &WritingSettings::default(),
        inputs(EnhancementPreset::CleanDictation),
    );
    assert!(
        config.site_pending,
        "warm-up must stay pending while initial hint capture is still in flight"
    );

    crate::recording::queue::set_hint_capture_pending(take.generation(), false);
    let (_app, resolved) = app_and_config(
        Some(take),
        || None,
        &WritingSettings::default(),
        inputs(EnhancementPreset::CleanDictation),
    );
    assert!(!resolved.site_pending);
}

fn send_request_in_browser(
    host: &str,
    rules: Vec<AppFormattingRule>,
    shortcut: bool,
) -> SendRequest {
    let generation = queue::test_take().generation();
    queue::set_hint(
        generation,
        ContextHint {
            browser_host: Some(host.into()),
            ..chrome_hint()
        },
    );
    send::pin_take(generation, rules);
    if shortcut {
        send::mark_send_take(generation);
    }
    send::for_take(generation)
}

#[test]
fn website_and_builtin_ai_enter_requests_carry_the_required_domain() {
    let _guard = lifecycle();
    let rule = |app_name: &str| AppFormattingRule {
        delivery_mode: crate::writing::AppDeliveryMode::Text,
        app_name: app_name.into(),
        preset: EnhancementPreset::Message,
        style_mode: None,
        enabled: true,
        press_enter: true,
    };
    assert_eq!(
        send_request_in_browser("chatgpt.com", vec![rule("chatgpt.com")], false),
        SendRequest::Enter {
            app_name: "Google Chrome".into(),
            matched_domain: Some("chatgpt.com".into()),
        }
    );
    assert_eq!(
        send_request_in_browser("chatgpt.com", vec![], true),
        SendRequest::Enter {
            app_name: "Google Chrome".into(),
            matched_domain: Some("chatgpt.com".into()),
        }
    );
}

fn website_enter_after_paste(host: Option<&str>) -> (Option<Result<(), send::SendSkipped>>, u32) {
    use crate::insertion::voice_keys::{BeforePaste, Focus};
    use std::cell::Cell;
    let before = BeforePaste {
        focus: Some(Focus {
            process_id: 7,
            window_id: "1".into(),
        }),
        app_name: Some("Google Chrome".into()),
        key_downs: 40,
    };
    let presses = Cell::new(0);
    let current = || Ok::<(), String>(());
    let start_app = || true;
    let observe = || before.clone();
    let watching = || true;
    let site_matches = |domain: &str| crate::insertion::site_guard::host_satisfies(domain, host);
    let mut press_enter = |ready: &dyn Fn() -> Result<(), String>| {
        ready()?;
        presses.set(presses.get() + 1);
        Ok(())
    };
    let result = send::after_paste(
        crate::commands::text::PasteOutcome::Pasted,
        true,
        true,
        &before,
        Some("chatgpt.com"),
        send::Keys {
            current: &current,
            start_app: &start_app,
            wait: &mut |_| {},
            observe: &observe,
            watching: &watching,
            site_matches: &site_matches,
            press_enter: &mut press_enter,
        },
    );
    (result, presses.get())
}

#[test]
fn website_scoped_enter_fails_closed_when_the_tab_changes_or_is_unreadable() {
    assert_eq!(
        website_enter_after_paste(Some("chatgpt.com")),
        (Some(Ok(())), 1)
    );
    for host in [Some("mail.google.com"), None] {
        assert_eq!(
            website_enter_after_paste(host),
            (Some(Err(send::SendSkipped::FocusChanged)), 0)
        );
    }
}
