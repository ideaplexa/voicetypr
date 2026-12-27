use super::*;

fn native() -> IndicOutputRule {
    IndicOutputRule {
        punctuation: IndicPunctuation::Native,
        numerals: IndicNumerals::Native,
        ..Default::default()
    }
}

#[test]
fn legacy_partial_and_unknown_values() {
    let old: WritingSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(old.indic_output, IndicOutputSettings::default());
    let saved:WritingSettings=serde_json::from_str(r#"{"indic_output":{"bn":{"script":"future","numerals":"native"},"hi":{"english_terms":"keep_latin","punctuation":"unknown"}}}"#).unwrap();
    let rules = sanitize_writing_settings(saved).indic_output;
    assert_eq!(rules.bn.numerals, IndicNumerals::Native);
    assert_eq!(rules.bn.script, IndicScript::AsRecognized);
    assert_eq!(rules.hi.english_terms, IndicEnglishTerms::KeepLatin);
    assert_eq!(rules.hi.punctuation, IndicPunctuation::AsRecognized);
    assert_eq!(rules.ur, IndicOutputRule::default());

    let regional: WritingSettings = serde_json::from_str(
        r#"{"indic_output":{"bn-BD":{"numerals":"native","punctuation":"native"},"hi_IN":{"numerals":"latin"},"UR-pk":{"punctuation":"full_stop"}}}"#,
    )
    .unwrap();
    assert_eq!(regional.indic_output.bn.numerals, IndicNumerals::Native);
    assert_eq!(
        regional.indic_output.bn.punctuation,
        IndicPunctuation::Native
    );
    assert_eq!(regional.indic_output.hi.numerals, IndicNumerals::Latin);
    assert_eq!(
        regional.indic_output.ur.punctuation,
        IndicPunctuation::FullStop
    );
}

#[test]
fn delivery_defaults_unknown_and_english_translation_are_inert() {
    let mut settings = WritingSettings::default();
    for code in ["bn-BD", "en", "auto", "unknown"] {
        let mut text = "মোট 7.".to_owned();
        let mut ops = vec![];
        let mut warnings = vec![];
        Delivery {
            settings: &settings,
            code,
            recognized: None,
            attempted: false,
            failed: false,
        }
        .apply(&mut text, &mut ops, &mut warnings);
        assert_eq!(text, "মোট 7.");
        assert!(ops.is_empty() && warnings.is_empty());
        settings.indic_output.bn = native();
    }
}

#[test]
fn assisted_unavailable_or_rejected_still_formats() {
    let mut settings = WritingSettings::default();
    settings.indic_output.bn = IndicOutputRule {
        script: IndicScript::Romanized,
        ..native()
    };
    for (own, failed, expected) in [
        (false, false, "indic_script_unavailable"),
        (true, true, "indic_script_rejected"),
    ] {
        assert_eq!(intent(&settings, "bn", own).is_some(), own);
        let mut text = "মোট 7.".to_owned();
        let mut ops = vec![];
        let mut warnings = vec![];
        Delivery {
            settings: &settings,
            code: "bn",
            recognized: None,
            attempted: own,
            failed,
        }
        .apply(&mut text, &mut ops, &mut warnings);
        assert_eq!(text, "মোট ৭।");
        assert_eq!(warnings[0].code, expected);
        assert_eq!(ops[0].kind, WritingOperationKind::IndicOutput);
    }
}

#[test]
fn own_polish_only_and_prompt_precedence() {
    use crate::ai::prompts::*;
    let mut settings = WritingSettings::default();
    settings.indic_output.hi.script = IndicScript::Romanized;
    for (run, builtin, local, translate) in [
        (false, false, false, false),
        (true, true, false, false),
        (true, true, true, false),
        (true, false, true, false),
        (true, false, false, true),
    ] {
        assert!(intent(
            &settings,
            "hi",
            own_provider(run, builtin, local, translate)
        )
        .is_none());
    }
    let own = own_provider(true, false, false, false);
    let rule = intent(&settings, "hi-IN", own);
    for keep in [false, true] {
        let prompt = build_prompt_with_wording(
            Some("GitHub"),
            &EnhancementOptions::default_for_ai_enabled(true),
            None,
            Some("hi"),
            None,
            keep,
        );
        assert_eq!(
            apply_indic_output_rules(prompt.clone(), intent(&settings, "ur", own).as_ref()),
            prompt
        );
        let changed = apply_indic_output_rules(prompt, rule.as_ref());
        assert!(changed.contains("Romanize"));
        assert_eq!(known_terms(&changed), "GitHub");
    }
}
