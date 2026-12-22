use super::*;

fn app(name: &str) -> ContextHint {
    ContextHint {
        app_name: Some(name.into()),
        ..ContextHint::default()
    }
}

fn browser(host: &str) -> ContextHint {
    ContextHint {
        app_name: Some("Google Chrome".into()),
        browser_host: Some(host.into()),
        ..ContextHint::default()
    }
}

fn on(line: &str) -> AgentNote {
    AgentNote {
        enabled: true,
        line: line.into(),
        ..AgentNote::default()
    }
}

#[test]
fn the_note_is_off_until_turned_on_and_offered_only_once() {
    let off = AgentNote::default();
    assert!(!off.enabled);
    assert!(off.use_default_ai_apps);
    assert_eq!(
        plan(&off, false, &app("Claude")),
        NotePlan::Offer {
            app: "claude".into()
        }
    );
    assert_eq!(plan(&off, true, &app("Claude")), NotePlan::Nothing);
}

#[test]
fn built_in_ai_apps_sites_and_terminal_agents_match() {
    let mut terminal = app("Terminal");
    terminal.polish_destination = Some(crate::writing::PolishDestination::AgentPrompt);
    for destination in [app("ChatGPT"), app("T3 Code"), terminal, browser("t3.chat")] {
        assert!(
            matches!(
                plan(&on("Dictated"), true, &destination),
                NotePlan::Add { .. }
            ),
            "destination should match: {destination:?}"
        );
    }
    for other in ["Slack", "Notes", "Mail"] {
        assert_eq!(plan(&on("Dictated"), true, &app(other)), NotePlan::Nothing);
    }
}

#[test]
fn built_in_matching_can_be_turned_off_while_targets_still_match() {
    let note = AgentNote {
        use_default_ai_apps: false,
        targets: vec!["T3 Code".into()],
        ..on("Dictated")
    };
    assert_eq!(plan(&note, true, &app("ChatGPT")), NotePlan::Nothing);
    assert!(matches!(
        plan(&note, true, &app("T3 Code")),
        NotePlan::Add { .. }
    ));
}

#[test]
fn website_targets_match_urls_on_domain_boundaries_only() {
    let note = AgentNote {
        targets: vec!["https://chatgpt.com/c/abc?x=1".into()],
        ..on("Dictated")
    };
    let matched = plan(&note, true, &browser("chatgpt.com"));
    assert_eq!(
        matched,
        NotePlan::Add {
            app: "google chrome".into(),
            session: "site:chatgpt.com".into(),
            line: "Dictated".into(),
            every_dictation: false,
            matched_domain: Some("chatgpt.com".into()),
        }
    );
    assert!(matches!(
        plan(&note, true, &browser("foo.chatgpt.com")),
        NotePlan::Add { .. }
    ));
    assert_eq!(
        plan(&note, true, &browser("evilchatgpt.com")),
        NotePlan::Nothing
    );
}

#[test]
fn browser_ai_site_notes_carry_a_domain_and_fail_closed_when_it_changes() {
    let NotePlan::Add {
        matched_domain: Some(domain),
        ..
    } = plan(&on("Dictated"), true, &browser("chatgpt.com"))
    else {
        panic!("built-in AI site should produce a website-scoped note");
    };
    assert_eq!(domain, "chatgpt.com");
    assert!(crate::insertion::site_guard::host_satisfies(
        &domain,
        Some("chatgpt.com")
    ));
    assert!(!crate::insertion::site_guard::host_satisfies(
        &domain,
        Some("mail.google.com")
    ));
    assert!(!crate::insertion::site_guard::host_satisfies(&domain, None));
}

#[test]
fn the_users_own_line_is_used_and_an_empty_one_falls_back_to_the_default() {
    let NotePlan::Add { line, .. } = plan(&on("  "), true, &app("Claude")) else {
        panic!("the note is on");
    };
    assert_eq!(line, crate::writing::DEFAULT_AGENT_NOTE);
    let NotePlan::Add { line, .. } = plan(&on("My line"), true, &app("Claude")) else {
        panic!("the note is on");
    };
    assert_eq!(line, "My line");
}

#[test]
fn once_per_session_uses_thirty_quiet_minutes_per_destination() {
    let start = Instant::now();
    assert!(first_of_session(&[], "site:chatgpt.com", start));
    let sessions = vec![("site:chatgpt.com".to_string(), start)];
    assert!(!first_of_session(
        &sessions,
        "site:chatgpt.com",
        start + Duration::from_secs(60)
    ));
    assert!(first_of_session(
        &sessions,
        "site:claude.ai",
        start + Duration::from_secs(60)
    ));
    assert!(first_of_session(
        &sessions,
        "site:chatgpt.com",
        start + SESSION_GAP
    ));
}

#[test]
fn every_dictation_never_suppresses_the_line() {
    let plan = NotePlan::Add {
        app: "claude".into(),
        session: "app:claude".into(),
        line: "Dictated".into(),
        every_dictation: true,
        matched_domain: None,
    };
    let now = Instant::now();
    assert_eq!(
        text_for(&plan, true, "One", now).as_deref(),
        Some("Dictated\n\nOne")
    );
    record_paste("app:claude", now);
    assert_eq!(
        text_for(&plan, true, "Two", now).as_deref(),
        Some("Dictated\n\nTwo")
    );
}

#[test]
fn once_per_session_goes_before_only_the_first_dictation() {
    let session = "app:note-once-test";
    let plan = NotePlan::Add {
        app: "claude".into(),
        session: session.into(),
        line: "Dictated".into(),
        every_dictation: false,
        matched_domain: None,
    };
    let now = Instant::now();
    assert_eq!(text_for(&plan, false, "Into another app", now), None);
    assert_eq!(
        text_for(&plan, true, "Fix the login bug", now).as_deref(),
        Some("Dictated\n\nFix the login bug")
    );
    record_paste(session, now);
    assert_eq!(text_for(&plan, true, "And the tests", now), None);
}

#[test]
fn the_line_goes_only_into_the_app_the_take_started_in() {
    assert!(same_app(" Claude ", "claude"));
    assert!(!same_app("TextEdit", "claude"));
    assert!(!in_app(&NotePlan::Nothing));
}

#[test]
fn a_pin_reads_the_delivery_time_browser_host_and_is_used_once() {
    let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let generation = crate::recording::queue::test_take().generation();
    let note = AgentNote {
        targets: vec!["chatgpt.com".into()],
        ..on("x")
    };
    let start = AtStart {
        note,
        offered: true,
    };
    let pinned_app = browser("chatgpt.com");
    crate::recording::queue::set_hint(generation, pinned_app.clone());
    pin_take(generation, &pinned_app, start);
    assert_eq!(
        for_take(generation),
        NotePlan::Add {
            app: "google chrome".into(),
            session: "site:chatgpt.com".into(),
            line: "x".into(),
            every_dictation: false,
            matched_domain: Some("chatgpt.com".into()),
        }
    );
    assert_eq!(for_take(generation), NotePlan::Nothing);
    let _ = crate::recording::queue::take_hint(generation);
}

#[test]
fn paste_boundary_holds_embedded_website_note_if_tab_switched_during_settle() {
    let plan = NotePlan::Add {
        app: "google chrome".into(),
        session: "site:chatgpt.com".into(),
        line: "Dictated".into(),
        every_dictation: true,
        matched_domain: Some("chatgpt.com".into()),
    };
    assert!(boundary_matches_with(
        true,
        &plan,
        |_| true,
        |d| { crate::insertion::site_guard::host_satisfies(d, Some("chatgpt.com")) }
    ));
    assert!(!boundary_matches_with(
        true,
        &plan,
        |_| true,
        |d| { crate::insertion::site_guard::host_satisfies(d, Some("mail.google.com")) }
    ));
    assert!(!boundary_matches_with(
        true,
        &plan,
        |_| true,
        |d| { crate::insertion::site_guard::host_satisfies(d, None) }
    ));
    assert!(!boundary_matches_with(true, &plan, |_| false, |_| true));
    // If no note was embedded, the note boundary check never blocks pasting plain text.
    assert!(boundary_matches_with(false, &plan, |_| false, |_| false));
}
