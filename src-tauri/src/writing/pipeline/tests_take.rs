use super::tests_shared::*;

#[test]
fn test_category_hint_none_when_no_active_app() {
    let settings = WritingSettings::default();
    let effective = resolve_pipeline_config(
        &settings,
        EnhancementPreset::CleanDictation,
        FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT,
        None,
        PipelineAiState::from_validated_ai_enabled(true),
    );
    assert_eq!(effective.category_hint, None);
}

#[test]
fn a_file_job_has_no_destination_app_and_reads_no_pin() {
    assert_eq!(
        job_app(None, || panic!("a file job must not read any app")),
        None
    );
}

#[test]
fn a_take_uses_the_app_pinned_at_its_start() {
    let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let slack = ContextHint {
        app_name: Some("Slack".into()),
        ..ContextHint::default()
    };
    let take = crate::recording::queue::test_take();
    crate::recording::queue::set_hint(take.generation(), slack.clone());
    let found = job_app(Some(take), || {
        panic!("a pinned take must not read the app in front")
    });
    assert_eq!(found, Some(slack));
}

mod take_app {
    use super::*;

    fn hint(name: &str) -> ContextHint {
        ContextHint {
            app_name: Some(name.into()),
            ..ContextHint::default()
        }
    }

    fn rule(app: &str, preset: EnhancementPreset) -> AppFormattingRule {
        AppFormattingRule {
            delivery_mode: crate::writing::AppDeliveryMode::Text,
            app_name: app.into(),
            preset,
            style_mode: None,
            enabled: true,
            press_enter: false,
        }
    }

    /// `test_take` advances the global recording generation, which lifecycle tests assert on.
    fn lifecycle() -> std::sync::MutexGuard<'static, ()> {
        crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// A take whose queue record holds `app` as its start app.
    fn started_in(app: &str) -> TakeId {
        let take = crate::recording::queue::test_take();
        crate::recording::queue::set_hint(take.generation(), hint(app));
        take
    }

    fn inputs(global_preset: EnhancementPreset) -> PipelineConfigInputs {
        PipelineConfigInputs {
            global_preset,
            final_text_language: FINAL_TEXT_LANGUAGE_SAME_AS_TRANSCRIPT.into(),
            ai_state: PipelineAiState::from_validated_ai_enabled(true),
        }
    }

    /// The take's config while `in_front` is the app in front at decision time.
    fn decided(
        take: Option<TakeId>,
        in_front: &str,
        settings: &WritingSettings,
        global: EnhancementPreset,
    ) -> EffectiveConfig {
        let in_front = hint(in_front);
        config_for_job(take, || Some(in_front), settings, inputs(global))
    }

    #[test]
    fn transcribe_or_translate_at_stop_follows_the_start_app_not_the_one_in_front() {
        let _lifecycle = lifecycle();
        let settings = WritingSettings {
            app_formatting_rules: vec![rule("slack", EnhancementPreset::PersonalDictation)],
            ..WritingSettings::default()
        };
        let global = EnhancementPreset::Writing;
        assert!(
            decided(Some(started_in("Slack")), "Notes", &settings, global).personal_dictation()
        );
        assert!(
            !decided(Some(started_in("Notes")), "Slack", &settings, global).personal_dictation()
        );
    }

    #[test]
    fn the_enhancing_state_follows_the_start_app_not_the_one_in_front() {
        let _lifecycle = lifecycle();
        let settings = WritingSettings {
            app_formatting_rules: vec![rule("slack", EnhancementPreset::PersonalDictation)],
            ..WritingSettings::default()
        };
        let global = EnhancementPreset::Writing;
        assert!(!decided(Some(started_in("Slack")), "Notes", &settings, global).polishes());
        assert!(decided(Some(started_in("Notes")), "Slack", &settings, global).polishes());
    }

    #[test]
    fn the_polish_prefetch_prompt_follows_the_start_app_not_the_one_in_front() {
        let _lifecycle = lifecycle();
        let settings = WritingSettings::default();
        let global = EnhancementPreset::CleanDictation;
        let config = decided(Some(started_in("Slack")), "Cursor", &settings, global);
        assert_eq!(config.category_hint, Some(classify(&hint("Slack"))));
        assert_ne!(config.category_hint, Some(classify(&hint("Cursor"))));
    }

    #[test]
    fn a_take_whose_pin_never_landed_reads_the_app_in_front_as_before() {
        let _lifecycle = lifecycle();
        let settings = WritingSettings {
            app_formatting_rules: vec![rule("slack", EnhancementPreset::PersonalDictation)],
            ..WritingSettings::default()
        };
        let unpinned = crate::recording::queue::test_take();
        let config = decided(
            Some(unpinned),
            "Slack",
            &settings,
            EnhancementPreset::Writing,
        );
        assert!(config.personal_dictation());
    }

    #[test]
    fn a_file_job_has_no_app_and_never_asks_what_is_in_front() {
        let settings = WritingSettings {
            app_formatting_rules: vec![rule("slack", EnhancementPreset::PersonalDictation)],
            ..WritingSettings::default()
        };
        let config = config_for_job(
            None,
            || panic!("a file job must not read the app in front"),
            &settings,
            inputs(EnhancementPreset::Writing),
        );
        assert!(!config.personal_dictation());
        assert_eq!(config.category_hint, None);
    }

    #[test]
    fn a_take_with_no_pin_is_written_in_the_style_of_the_app_in_front() {
        let _lifecycle = lifecycle();
        let settings = WritingSettings {
            app_formatting_rules: vec![rule("slack", EnhancementPreset::PersonalDictation)],
            ..WritingSettings::default()
        };
        let unpinned = crate::recording::queue::test_take();
        let (app, config) = app_and_config(
            Some(unpinned),
            || Some(hint("Slack")),
            &settings,
            inputs(EnhancementPreset::Writing),
        );
        assert_eq!(app, Some(hint("Slack")));
        assert_eq!(config.preset, EnhancementPreset::PersonalDictation);
    }

    #[test]
    fn a_take_with_a_pin_never_reads_the_app_in_front() {
        let _lifecycle = lifecycle();
        let settings = WritingSettings {
            app_formatting_rules: vec![rule("slack", EnhancementPreset::PersonalDictation)],
            ..WritingSettings::default()
        };
        let take = started_in("Slack");
        // Every writing run of a take (one per speaker) gets its start app.
        for _ in 0..2 {
            let (app, config) = app_and_config(
                Some(take),
                || panic!("a pinned take must not read the app in front"),
                &settings,
                inputs(EnhancementPreset::Writing),
            );
            assert_eq!(app, Some(hint("Slack")));
            assert_eq!(config.preset, EnhancementPreset::PersonalDictation);
        }
    }

    #[test]
    fn reading_the_start_app_leaves_it_for_the_take_s_writing() {
        let _lifecycle = lifecycle();
        let take = started_in("Slack");
        assert_eq!(job_app(Some(take), || None), Some(hint("Slack")));
        assert_eq!(
            crate::recording::queue::take_hint(take.generation()),
            Some(hint("Slack"))
        );
    }
}
