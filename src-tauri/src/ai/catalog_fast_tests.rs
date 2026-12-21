use super::catalog;

#[test]
fn reasoning_resolution_covers_sparse_ladders() {
    let resolve = |levels: &[&str], stored| {
        catalog::resolve_supported_reasoning_level_for_test(
            &levels
                .iter()
                .map(|level| (*level).to_string())
                .collect::<Vec<_>>(),
            stored,
        )
    };
    assert_eq!(
        resolve(&["none", "low", "high"], None).as_deref(),
        Some("low")
    );
    assert_eq!(
        resolve(&["minimal", "high"], None).as_deref(),
        Some("minimal")
    );
    assert_eq!(resolve(&["high"], Some("medium")).as_deref(), Some("high"));
    assert_eq!(resolve(&[], Some("medium")), None);
}

#[test]
fn is_small_fast_model_matches_fast_tiers_case_insensitively_and_with_prefixes() {
    for fast_id in [
        "gpt-4.1-nano",
        "gpt-5-mini",
        "gemini-2.5-flash-lite",
        "claude-haiku-5-5",
        "gpt-6-luna",
        "openai/gpt-6-luna",
        "google/gemini-3.5-flash-lite",
        "OPENAI/GPT-5-MINI",
    ] {
        assert!(
            catalog::is_small_fast_model(fast_id),
            "{fast_id} should match"
        );
    }

    for slow_id in [
        "gpt-4o",
        "gpt-5",
        "claude-sonnet-5-5",
        "claude-opus-4-6",
        "gemini-2.5-pro",
        "anthropic/claude-sonnet-5.5",
        "private-model",
        "",
    ] {
        assert!(
            !catalog::is_small_fast_model(slow_id),
            "{slow_id} should not match"
        );
    }
}

#[test]
fn fast_default_model_id_prefers_recommended_small_fast_models() {
    assert_eq!(catalog::fast_default_model_id("openai"), Some("gpt-6-luna"));
    assert_eq!(
        catalog::fast_default_model_id("anthropic"),
        Some("claude-haiku-5-5")
    );
    assert_eq!(
        catalog::fast_default_model_id("gemini"),
        Some("gemini-3.5-flash-lite")
    );
    assert_eq!(
        catalog::fast_default_model_id("openrouter"),
        Some("openai/gpt-6-luna")
    );
    assert_eq!(catalog::fast_default_model_id("custom"), None);
    for cli in ["claude-code", "pi", "omp", "codex", "opencode", "fx", "agy"] {
        assert_eq!(catalog::fast_default_model_id(cli), None, "{cli}");
    }
}

#[test]
fn stable_native_recommendations_and_cheap_key_probes_survive_beta_merge() {
    for (provider, expected, probe_effort) in [
        ("openai", ["gpt-6-luna", "gpt-5.6-luna"], "none"),
        (
            "anthropic",
            ["claude-haiku-5-5", "claude-sonnet-5-5"],
            "none",
        ),
        (
            "gemini",
            ["gemini-3.5-flash-lite", "gemini-3.8-flash"],
            "minimal",
        ),
    ] {
        let recommended = catalog::recommended_models(provider);
        let ids: Vec<_> = recommended
            .iter()
            .map(|model| model.model_id.as_str())
            .collect();
        assert_eq!(ids, expected, "{provider}");
        let model = catalog::default_model_id(provider).unwrap();
        assert_eq!(model, expected[0]);
        assert_eq!(
            catalog::lowest_reasoning_level(provider, model).as_deref(),
            Some(probe_effort)
        );
    }
    assert_eq!(
        catalog::resolve_model("anthropic", "claude-haiku-5-5").as_deref(),
        Some("claude-haiku-5-5")
    );
}
