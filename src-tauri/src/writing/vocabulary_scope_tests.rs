use super::{
    cloud_prompt, compile_deepgram_keyterms, compile_parakeet_custom_vocabulary,
    compile_soniox_context, effective_vocabulary_terms, sanitize_writing_settings,
    vocabulary_scope::{match_projects_in_title, rank, resolve},
    vocabulary_usage::{self, VocabularyUsageEntry},
    ContextHint, CustomWord, TermScope, TextReplacementRule, WritingSettings,
};

fn project_word(phrase: &str, heard: Option<&str>, project: &str) -> CustomWord {
    CustomWord {
        scope: TermScope::Project {
            project_name: project.into(),
        },
        phrase: phrase.into(),
        spoken_form: heard.map(str::to_owned),
        enabled: true,
        ..Default::default()
    }
}

fn app_word(phrase: &str, heard: Option<&str>, app: &str) -> CustomWord {
    CustomWord {
        scope: TermScope::App {
            app_name: app.into(),
        },
        phrase: phrase.into(),
        spoken_form: heard.map(str::to_owned),
        enabled: true,
        ..Default::default()
    }
}

fn global_word(phrase: &str, heard: Option<&str>) -> CustomWord {
    CustomWord {
        scope: TermScope::Global,
        phrase: phrase.into(),
        spoken_form: heard.map(str::to_owned),
        enabled: true,
        ..Default::default()
    }
}

#[test]
fn match_projects_in_title_respects_boundaries_and_avoids_false_positives() {
    let settings = WritingSettings {
        custom_words: vec![
            project_word("HyperFrames", None, "VoiceTypr"),
            project_word("Duplicate", None, " voicetypr "),
            project_word("Dash", None, "my-project"),
            project_word("Spaced", None, "T3 Code"),
            project_word("Short", None, "app"),
            project_word("Off", None, "disabled-proj"),
            global_word("GlobalOnly", None),
        ],
        ..Default::default()
    };
    let mut settings = settings;
    settings.custom_words[5].enabled = false;

    for title in [
        "editor.rs — voicetypr",
        "~/dev/voicetypr",
        "PR #418 · ideaplexa/voicetypr",
        "voicetypr — zsh",
        "VOICETYPR",
    ] {
        assert_eq!(
            match_projects_in_title(title, &settings),
            vec!["voicetypr"],
            "expected voicetypr match for {title:?}"
        );
    }

    assert_eq!(
        match_projects_in_title("code ~/my-project/src/main.rs", &settings),
        vec!["my-project"]
    );
    assert_eq!(
        match_projects_in_title("voicetypr — T3 Code", &settings),
        vec!["voicetypr", "t3 code"]
    );
    // Reject hyphenated/dotted identifier false positives (e.g. my-app, Slack.app, api.ts).
    for title in [
        "Apple — Notes",
        "happy path",
        "my_app — Cursor",
        "my-app — Cursor",
        "Slack.app",
        "company-app-gateway",
    ] {
        assert!(
            match_projects_in_title(title, &settings).is_empty(),
            "unexpected project match for {title:?}"
        );
    }

    // Boundary rejections: never match substrings or underscore-joined tokens.
    for title in ["Apple", "happy", "my_app", "app_v2", "disabled-proj", ""] {
        assert!(
            match_projects_in_title(title, &settings).is_empty(),
            "unexpected match for {title:?}"
        );
    }

    // Empty settings return empty without leaking title contents.
    assert!(
        match_projects_in_title("secret/project-title", &WritingSettings::default()).is_empty()
    );
}

#[test]
fn resolve_enforces_three_tier_project_over_app_over_global_precedence() {
    let mut settings = WritingSettings {
        custom_words: vec![
            global_word("GlobalOnly", Some("glob")),
            global_word("Shared", Some("shared")),
            global_word("AppWinsGlobal", Some("app win")),
            global_word("ProjWinsAll", Some("proj win")),
            app_word("AppOnly", Some("app only"), "Code"),
            app_word("AppWinsGlobal", Some("app win"), "Code"),
            app_word("AppLosesToProj", Some("proj win"), "Code"),
            app_word("Shared", Some("other app"), "Code"),
            project_word("ProjOnly", Some("proj only"), "voicetypr"),
            project_word("ProjWinsAll", Some("proj win"), "voicetypr"),
            project_word("Shared", Some("proj shared"), "voicetypr"),
            project_word("UnmatchedProj", Some("proj win"), "other-repo"),
        ],
        replacements: vec![
            TextReplacementRule {
                from: "proj win".into(),
                to: "ReplacementLoses".into(),
                enabled: true,
                ..Default::default()
            },
            TextReplacementRule {
                from: "kept".into(),
                to: "ReplacementKept".into(),
                enabled: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    // Active project + active app: Project > App > Global.
    settings.vocabulary.context.app_name = Some("Code".into());
    settings.vocabulary.context.matched_projects = vec!["voicetypr".into()];
    let resolved = resolve(&settings, None);
    let phrases: Vec<&str> = resolved
        .custom_words
        .iter()
        .map(|w| w.phrase.as_str())
        .collect();
    assert!(phrases.contains(&"ProjOnly"));
    assert!(phrases.contains(&"ProjWinsAll"));
    assert!(phrases.contains(&"AppOnly"));
    assert!(phrases.contains(&"AppWinsGlobal"));
    assert!(phrases.contains(&"GlobalOnly"));
    assert!(!phrases.contains(&"AppLosesToProj"));
    assert!(!phrases.contains(&"UnmatchedProj"));
    // "Shared" should appear only once, from the Project scope.
    let shared: Vec<_> = resolved
        .custom_words
        .iter()
        .filter(|w| w.phrase == "Shared")
        .collect();
    assert_eq!(shared.len(), 1);
    assert!(matches!(shared[0].scope, TermScope::Project { .. }));
    assert_eq!(shared[0].spoken_form.as_deref(), Some("proj shared"));
    // Replacements claimed by Project are dropped; unclaimed ones survive.
    assert_eq!(
        resolved
            .replacements
            .iter()
            .map(|r| r.to.as_str())
            .collect::<Vec<_>>(),
        vec!["ReplacementKept"]
    );

    // Without matching project, Project terms drop and do NOT shadow App/Global.
    settings.vocabulary.context.matched_projects.clear();
    let no_project = resolve(&settings, None);
    let phrases: Vec<&str> = no_project
        .custom_words
        .iter()
        .map(|w| w.phrase.as_str())
        .collect();
    assert!(!phrases.contains(&"ProjOnly"));
    assert!(phrases.contains(&"AppLosesToProj"));
    assert!(phrases.contains(&"AppWinsGlobal"));
    let shared: Vec<_> = no_project
        .custom_words
        .iter()
        .filter(|w| w.phrase == "Shared")
        .collect();
    assert_eq!(shared.len(), 1);
    assert!(matches!(shared[0].scope, TermScope::App { .. }));

    // Disabled matching Project term must not shadow App or Global.
    settings.vocabulary.context.matched_projects = vec!["voicetypr".into()];
    settings.custom_words[9].enabled = false; // ProjWinsAll
    let disabled_proj = resolve(&settings, None);
    let phrases: Vec<&str> = disabled_proj
        .custom_words
        .iter()
        .map(|w| w.phrase.as_str())
        .collect();
    assert!(phrases.contains(&"AppLosesToProj"));
}

#[test]
fn rank_orders_project_above_app_above_global_across_engines() {
    let now = 10_000_000i64;
    let global = global_word("GlobalHot", Some("global hot"));
    let app = app_word("AppWarm", Some("app warm"), "Cursor");
    let proj = project_word("ProjectFresh", Some("proj fresh"), "voicetypr");
    let mut settings = WritingSettings {
        custom_words: vec![global.clone(), app.clone(), proj.clone()],
        ..Default::default()
    };
    settings.vocabulary.now = now;
    settings.vocabulary.context.app_name = Some("Cursor".into());
    settings.vocabulary.context.matched_projects = vec!["voicetypr".into()];
    settings.vocabulary.usage.insert(
        vocabulary_usage::key(&global),
        VocabularyUsageEntry {
            hit_count: 100,
            last_used_at: Some(now - 5),
        },
    );
    settings.vocabulary.usage.insert(
        vocabulary_usage::key(&app),
        VocabularyUsageEntry {
            hit_count: 50,
            last_used_at: Some(now - 5),
        },
    );

    let mut terms = vec![
        "GlobalHot".to_owned(),
        "AppWarm".to_owned(),
        "ProjectFresh".to_owned(),
    ];
    rank(&settings, &mut terms);
    assert_eq!(terms, vec!["ProjectFresh", "AppWarm", "GlobalHot"]);

    let effective = effective_vocabulary_terms(&settings, None);
    assert_eq!(effective, vec!["ProjectFresh", "AppWarm", "GlobalHot"]);

    // Verify project name never leaks into any engine output.
    let outputs = [
        cloud_prompt(&settings, None, 672).unwrap_or_default(),
        compile_deepgram_keyterms(&settings, None).join(","),
        serde_json::to_string(&compile_soniox_context(&settings, None)).unwrap(),
        compile_parakeet_custom_vocabulary(&settings, None)
            .iter()
            .map(|t| t.text.clone())
            .collect::<Vec<_>>()
            .join(","),
    ];
    for output in outputs {
        assert!(output.contains("ProjectFresh"), "{output}");
        assert!(!output.to_lowercase().contains("voicetypr"), "{output}");
    }
}

#[test]
fn context_hint_never_serializes_or_debug_prints_matched_projects_or_title() {
    let hint = ContextHint {
        app_name: Some("Cursor".into()),
        window_title: Some("secret-contract.pdf — voicetypr".into()),
        matched_projects: vec!["voicetypr".into(), "secret-project".into()],
        ..Default::default()
    };
    let json = serde_json::to_string(&hint).unwrap();
    assert!(!json.contains("window_title"));
    assert!(!json.contains("matched_projects"));
    assert!(!json.contains("secret-contract"));
    assert!(!json.contains("secret-project"));
    assert!(!json.contains("voicetypr"));

    let debug = format!("{hint:?}");
    assert!(!debug.contains("window_title"));
    assert!(!debug.contains("matched_projects"));
    assert!(!debug.contains("secret-contract"));
    assert!(!debug.contains("secret-project"));
    assert!(!debug.contains("voicetypr"));

    let scope_ctx = super::vocabulary_scope::VocabularyScopeContext {
        app_name: Some("Cursor".into()),
        process_stem: Some("cursor".into()),
        matched_projects: vec!["secret-project".into()],
        language: Some("en".into()),
    };
    let scope_debug = format!("{scope_ctx:?}");
    assert!(!scope_debug.contains("secret-project"));
}

#[test]
fn usage_keys_are_opaque_and_distinct_per_scope() {
    let g = vocabulary_usage::key(&global_word("Voicetypr", None));
    let a = vocabulary_usage::key(&app_word("Voicetypr", None, "Slack"));
    let p = vocabulary_usage::key(&project_word("Voicetypr", None, "my-secret-repo"));
    let p_norm = vocabulary_usage::key(&project_word(" voicetypr ", None, " MY-SECRET-REPO "));
    // Pin literal SHA-256 hex vectors for legacy Global and App keys so hash format never drifts.
    assert_eq!(
        g,
        "98c45978ae5abe59213a2758cec834fcbd08be86dae48d7bebd12d8a59f2c484"
    );
    assert_eq!(
        a,
        "aa0f6b0144ae413b99158d286eb4a3e610faae0be611d68610ee520f9a810e3a"
    );
    assert_ne!(g, a);
    assert_ne!(g, p);
    assert_ne!(a, p);
    assert_eq!(p, p_norm);
    for secret in ["voicetypr", "slack", "my-secret-repo", "project:"] {
        assert!(!p.to_lowercase().contains(secret));
    }
}

#[test]
fn project_scope_serde_sanitization_and_profile_merge_keep_scopes_independent() {
    let legacy_global: TermScope = serde_json::from_str(r#"{"kind":"global"}"#).unwrap();
    let legacy_app: TermScope =
        serde_json::from_str(r#"{"kind":"app","app_name":"Slack"}"#).unwrap();
    assert_eq!(legacy_global, TermScope::Global);
    assert_eq!(
        legacy_app,
        TermScope::App {
            app_name: "Slack".into()
        }
    );

    let project = TermScope::Project {
        project_name: "voicetypr".into(),
    };
    let json = serde_json::to_value(&project).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"kind":"project","project_name":"voicetypr"})
    );
    assert_eq!(serde_json::from_value::<TermScope>(json).unwrap(), project);

    let sanitized = sanitize_writing_settings(WritingSettings {
        custom_words: vec![
            global_word("Shared", None),
            app_word("Shared", None, " Slack "),
            project_word("Shared", None, " voicetypr "),
            project_word("Empty", None, "   "),
            project_word("Control", None, "bad\nname"),
        ],
        ..Default::default()
    });
    assert_eq!(sanitized.custom_words.len(), 3);
    assert_eq!(
        sanitized.custom_words[2].scope,
        TermScope::Project {
            project_name: "voicetypr".into()
        }
    );

    let existing = WritingSettings {
        custom_words: vec![global_word("Shared", Some("g"))],
        ..Default::default()
    };
    let imported = WritingSettings {
        custom_words: vec![
            app_word("Shared", Some("a"), "Slack"),
            project_word("Shared", Some("p"), "voicetypr"),
            global_word("Shared", Some("ignored")),
        ],
        ..Default::default()
    };
    let merged = crate::profile::merge_writing_settings(&existing, &imported);
    assert_eq!(merged.custom_words.len(), 3);
    assert_eq!(merged.custom_words[0].spoken_form.as_deref(), Some("g"));
    assert_eq!(merged.custom_words[1].spoken_form.as_deref(), Some("a"));
    assert_eq!(merged.custom_words[2].spoken_form.as_deref(), Some("p"));
}
