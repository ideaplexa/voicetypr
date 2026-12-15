//! Resolve only the pinned start app. A late foreground lookup could leak terms.
use super::{
    app_category::process_stem_lower,
    language_scope_matches,
    vocabulary_usage::{self, Usage},
    AppCategory, ContextHint, TermScope, TermSource, WritingSettings,
};
use std::collections::{HashMap, HashSet};

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub(crate) struct VocabularyScopeContext {
    pub app_name: Option<String>,
    pub process_stem: Option<String>,
    pub language: Option<String>,
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub context: VocabularyScopeContext,
    pub usage: Usage,
    pub now: i64,
}

pub(crate) fn load<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    generation: Option<u64>,
) -> Result<WritingSettings, String> {
    let mut settings = super::load_writing_settings(app)?;
    let hint = generation
        .filter(|&g| {
            crate::recording::queue::desktop_dictation(g) && !crate::recording::headless::is(g)
        })
        .and_then(crate::recording::queue::hint)
        .filter(|_| !keytrigger::backend::secure_input_enabled())
        .unwrap_or_default();
    settings.vocabulary = Snapshot {
        context: VocabularyScopeContext {
            app_name: hint.app_name,
            process_stem: hint.process_path.as_deref().and_then(process_stem_lower),
            language: None,
        },
        usage: vocabulary_usage::read(app).unwrap_or_default(),
        now: chrono::Utc::now().timestamp(),
    };
    Ok(settings)
}

fn normalized(s: &str) -> String {
    s.trim().to_lowercase()
}

/// Preserve settings order for the deterministic regex cache. Only provider lists are ranked.
pub(crate) fn resolve(settings: &WritingSettings, language: Option<&str>) -> WritingSettings {
    let mut result = settings.clone();
    let context = &mut result.vocabulary.context;
    context.language = language.map(str::to_owned);
    let names: Vec<_> = [&context.app_name, &context.process_stem]
        .into_iter()
        .flatten()
        .map(|s| normalized(s))
        .collect();
    let terminal = names.iter().any(|name| {
        super::classify(&ContextHint {
            app_name: Some(name.clone()),
            ..Default::default()
        }) == AppCategory::Terminal
    });
    result.custom_words.retain(|w| {
        w.enabled && language_scope_matches(w.language.as_deref(), context.language.as_deref())
    });
    let best = result
        .custom_words
        .iter()
        .filter_map(|word| {
            let TermScope::App { app_name } = &word.scope else {
                return None;
            };
            let scope = normalized(app_name);
            (!scope.is_empty()
                && names
                    .iter()
                    .any(|name| name == &scope || (!terminal && name.contains(&scope))))
            .then_some(scope)
        })
        .max_by_key(|s| (s.len(), s.clone()));
    let mut claimed = HashSet::new();
    result.custom_words.retain(|word| match &word.scope {
        TermScope::Global => true,
        TermScope::App { app_name } if Some(normalized(app_name)) == best => {
            claimed.insert(normalized(&word.phrase));
            if let Some(alias) = &word.spoken_form {
                claimed.insert(normalized(alias));
            }
            true
        }
        _ => false,
    });
    let overlaps = |s: &str| claimed.contains(&normalized(s));
    result.custom_words.retain(|w| {
        w.scope != TermScope::Global
            || !(overlaps(&w.phrase) || w.spoken_form.as_deref().is_some_and(overlaps))
    });
    result
        .replacements
        .retain(|r| !overlaps(&r.from) && !overlaps(&r.to));
    result
}

pub(super) fn rank(settings: &WritingSettings, terms: &mut [String]) {
    let snapshot = &settings.vocabulary;
    let mut scores = HashMap::new();
    for word in &settings.custom_words {
        let usage = snapshot
            .usage
            .get(&vocabulary_usage::key(word))
            .copied()
            .unwrap_or_default();
        let recency = usage
            .last_used_at
            .map_or(0, |t| match snapshot.now.saturating_sub(t) {
                ..=604_800 => 3,
                604_801..=2_592_000 => 2,
                2_592_001..=7_776_000 => 1,
                _ => 0,
            });
        let frequency = usage.hit_count.saturating_add(1).ilog2().min(3);
        let score = (
            word.scope != TermScope::Global,
            recency + frequency,
            word.source == TermSource::Learned,
        );
        let entry = scores.entry(normalized(&word.phrase)).or_default();
        *entry = score.max(*entry);
    }
    terms.sort_by_cached_key(|phrase| {
        (
            std::cmp::Reverse(scores.get(&normalized(phrase)).copied().unwrap_or_default()),
            phrase.clone(),
        )
    });
}

pub(crate) fn whisper(
    app: &tauri::AppHandle,
    generation: u64,
    language: Option<&str>,
) -> Option<String> {
    super::compile_whisper_initial_prompt_for_settings(
        &load(app, Some(generation)).unwrap_or_default(),
        language,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writing::*;
    use vocabulary_usage::{key, VocabularyUsageEntry};

    fn word(phrase: &str, heard: &str, app: Option<&str>) -> CustomWord {
        CustomWord {
            phrase: phrase.into(),
            spoken_form: Some(heard.into()),
            enabled: true,
            scope: app
                .map(|name| TermScope::App {
                    app_name: name.into(),
                })
                .unwrap_or_default(),
            ..Default::default()
        }
    }

    #[test]
    fn legacy_defaults_and_scoped_settings_survive_save_reload() {
        let legacy: CustomWord = serde_json::from_str(r#"{"phrase":"old"}"#).unwrap();
        assert_eq!(
            (&legacy.scope, legacy.source),
            (&TermScope::Global, TermSource::Manual)
        );
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = tauri::test::mock_context(tauri::test::noop_assets());
        ctx.config_mut().identifier = dir.path().to_str().unwrap().to_string();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(ctx)
            .unwrap();
        let mut scoped = word("JEV", "Jeff", Some(" Slack "));
        scoped.source = TermSource::Learned;
        let settings = WritingSettings {
            custom_words: vec![legacy.clone(), scoped, word("NoLeak", "never", Some("  "))],
            ..Default::default()
        };
        save_writing_settings(app.handle(), &settings).unwrap();
        let saved = load_writing_settings(app.handle()).unwrap();
        assert_eq!(
            saved.custom_words,
            vec![
                legacy,
                CustomWord {
                    source: TermSource::Learned,
                    ..word("JEV", "Jeff", Some("Slack"))
                }
            ]
        );
    }

    #[test]
    fn all_consumers_share_scope_and_never_compile_identity() {
        let mut settings = WritingSettings {
            custom_words: vec![word("JEV", "Jeff", Some("Slack"))],
            ..Default::default()
        };
        for app in [Some("SLACK Desktop"), Some("Terminal"), None, Some("Mail")] {
            settings.vocabulary.context.app_name = app.map(String::from);
            let visible = app == Some("SLACK Desktop");
            let outputs = [
                compile_whisper_initial_prompt_for_settings(&settings, None).unwrap_or_default(),
                cloud_prompt(&settings, None, 672).unwrap_or_default(),
                serde_json::to_string(&compile_soniox_context(&settings, None)).unwrap(),
                compile_deepgram_keyterms(&settings, None).join(","),
                compile_parakeet_custom_vocabulary(&settings, None)
                    .iter()
                    .map(|t| t.text.clone())
                    .collect::<String>(),
                smart_formatting_ai_context(&settings, None).unwrap_or_default(),
                effective_vocabulary_terms(&settings, None).join(","),
                super::super::vocabulary::case_protected_vocabulary_terms(&settings, None)
                    .join(","),
                apply_library_rules("Jeff", &settings, None, &mut vec![]).text,
            ];
            for output in outputs {
                assert_eq!(output.contains("JEV"), visible, "{output}");
                assert!(!output.to_lowercase().contains("slack"));
            }
        }
    }

    #[test]
    fn longest_app_wins_collisions_only_if_active_and_terminals_require_exact_match() {
        let mut s = WritingSettings {
            custom_words: vec![
                word("Global", "Jeff", None),
                word("JEV", "other", None),
                word("Short", "Jeff", Some("sla")),
                word("JEV", "Jeff", Some("Slack")),
            ],
            ..Default::default()
        };
        s.vocabulary.context.process_stem = Some("slack".into());
        assert_eq!(effective_vocabulary_terms(&s, None), ["JEV"]);
        s.custom_words[2].enabled = false;
        s.custom_words[3].enabled = false;
        assert_eq!(effective_vocabulary_terms(&s, None), ["Global", "JEV"]);
        s.vocabulary.context.process_stem = Some("Terminal".into());
        s.custom_words.push(word("Bad", "Jeff", Some("Term")));
        assert_eq!(effective_vocabulary_terms(&s, None), ["Global", "JEV"]);
    }

    #[test]
    fn ranked_pairs_fit_whole_and_are_repeatable() {
        let mut s = WritingSettings {
            custom_words: (0..60)
                .map(|i| {
                    word(
                        &format!("Éclair{i:02}"),
                        &format!("spoken {i:02}"),
                        (i == 59).then_some("Slack"),
                    )
                })
                .collect(),
            ..Default::default()
        };
        s.vocabulary.context.app_name = Some("Slack".into());
        s.vocabulary.now = 1_000_000;
        s.vocabulary.usage.insert(
            key(&s.custom_words[58]),
            VocabularyUsageEntry {
                hit_count: 8,
                last_used_at: Some(999_999),
            },
        );
        for limit in [672, 900] {
            let compile = || cloud_prompt(&s, Some("en"), limit).unwrap();
            let prompt = compile();
            assert_eq!(prompt, compile());
            assert!(prompt.len() <= limit);
            let list = prompt
                .strip_prefix(&format!("{WHISPER_STYLE_HINT} Preferred spellings: "))
                .unwrap()
                .strip_suffix('.')
                .unwrap();
            assert!(list
                .starts_with("Éclair59 (spoken 59), Éclair58 (spoken 58), Éclair00 (spoken 00)"));
            for pair in list.split(", ") {
                assert!(s.custom_words.iter().any(|w| format!(
                    "{} ({})",
                    w.phrase,
                    w.spoken_form.as_ref().unwrap()
                ) == pair));
            }
        }
    }

    #[test]
    fn concurrent_increments_count_once_per_output_and_store_only_opaque_keys() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = tauri::test::mock_context(tauri::test::noop_assets());
        ctx.config_mut().identifier = dir.path().to_str().unwrap().to_string();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(ctx)
            .unwrap();
        let settings = WritingSettings {
            custom_words: vec![word("JEV", "Jeff", Some("Slack"))],
            ..Default::default()
        };
        assert!(vocabulary_usage::hits(&settings, "JEVs aJEV").is_empty());
        let keys = vocabulary_usage::hits(&settings, "jev, JEV! private sentence");
        assert_eq!(keys.len(), 1);
        std::thread::scope(|scope| {
            for _ in 0..16 {
                let handle = app.handle().clone();
                let keys = keys.clone();
                scope.spawn(move || vocabulary_usage::record(&handle, keys));
            }
        });
        let usage = vocabulary_usage::read(app.handle()).unwrap();
        assert_eq!(usage[&keys[0]].hit_count, 16);
        let serialized = serde_json::to_string(&usage).unwrap().to_lowercase();
        for secret in ["slack", "jev", "private", "jeff"] {
            assert!(!serialized.contains(secret));
        }
    }
}
