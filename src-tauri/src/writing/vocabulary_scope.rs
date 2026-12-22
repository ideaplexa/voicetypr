//! Resolve only the pinned start app. A late foreground lookup could leak terms.
use super::{
    app_category::process_stem_lower,
    language_scope_matches,
    vocabulary_usage::{self, Usage},
    TermScope, TermSource, WritingSettings,
};
use std::collections::{HashMap, HashSet};

#[derive(Default, Clone, PartialEq, Eq)]
pub(crate) struct VocabularyScopeContext {
    pub app_name: Option<String>,
    pub process_stem: Option<String>,
    pub matched_projects: Vec<String>,
    pub language: Option<String>,
}

impl std::fmt::Debug for VocabularyScopeContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VocabularyScopeContext")
            .field("has_app", &self.app_name.is_some())
            .field("matched_project_count", &self.matched_projects.len())
            .field("language", &self.language)
            .finish()
    }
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
        .and_then(|g| {
            crate::recording::queue::wait_for_hint(g, std::time::Duration::from_millis(50));
            if has_enabled_project_terms(&settings) {
                crate::recording::queue::wait_for_projects(g, std::time::Duration::from_millis(50));
            }
            crate::recording::queue::hint(g)
        })
        .filter(|_| !keytrigger::backend::secure_input_enabled())
        .unwrap_or_default();
    settings.vocabulary = Snapshot {
        context: VocabularyScopeContext {
            app_name: hint.app_name,
            process_stem: hint.process_path.as_deref().and_then(process_stem_lower),
            matched_projects: hint.matched_projects,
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

fn normalized_app_id(s: &str) -> String {
    let trimmed = normalized(s);
    trimmed
        .strip_suffix(".app")
        .or_else(|| trimmed.strip_suffix(".exe"))
        .unwrap_or(&trimmed)
        .to_owned()
}

pub(crate) fn has_enabled_project_terms(settings: &WritingSettings) -> bool {
    settings.custom_words.iter().any(|w| {
        w.enabled
            && matches!(&w.scope, TermScope::Project { project_name } if !project_name.trim().is_empty())
    })
}

/// Return deduplicated normalized names of configured enabled `Project` scopes
/// that appear in `title` on strict token/path-segment boundaries. Never returns
/// raw window titles or substrings outside the user's configured project names.
pub(crate) fn match_projects_in_title(title: &str, settings: &WritingSettings) -> Vec<String> {
    if !has_enabled_project_terms(settings) {
        return Vec::new();
    }
    let lower_title = title.to_lowercase();
    let boundary = |c: char| !c.is_alphanumeric() && c != '_' && c != '-' && c != '.';
    let mut seen = HashSet::new();
    let mut matched = Vec::new();
    for word in &settings.custom_words {
        let TermScope::Project { project_name } = &word.scope else {
            continue;
        };
        if !word.enabled {
            continue;
        }
        let needle = normalized(project_name);
        if needle.is_empty() || !seen.insert(needle.clone()) {
            continue;
        }
        if lower_title.match_indices(&needle).any(|(i, _)| {
            lower_title[..i].chars().next_back().is_none_or(boundary)
                && lower_title[i + needle.len()..]
                    .chars()
                    .next()
                    .is_none_or(boundary)
        }) {
            matched.push(needle);
        }
    }
    matched
}

fn scope_tier(scope: &TermScope) -> u8 {
    match scope {
        TermScope::Project { .. } => 2,
        TermScope::App { .. } => 1,
        TermScope::Global => 0,
    }
}

fn insert_claims(set: &mut HashSet<String>, word: &super::CustomWord) {
    let phrase = normalized(&word.phrase);
    if !phrase.is_empty() {
        set.insert(phrase);
    }
    if let Some(alias) = word.spoken_form.as_deref() {
        let alias = normalized(alias);
        if !alias.is_empty() {
            set.insert(alias);
        }
    }
}

/// Preserve settings order for the deterministic regex cache. Only provider lists are ranked.
pub(crate) fn resolve(settings: &WritingSettings, language: Option<&str>) -> WritingSettings {
    let mut result = settings.clone();
    let context = &mut result.vocabulary.context;
    context.language = language.map(str::to_owned);
    let names: HashSet<_> = [&context.app_name, &context.process_stem]
        .into_iter()
        .flatten()
        .map(|s| normalized_app_id(s))
        .filter(|s| !s.is_empty())
        .collect();
    let projects: HashSet<_> = context
        .matched_projects
        .iter()
        .map(|s| normalized(s))
        .filter(|s| !s.is_empty())
        .collect();
    result.custom_words.retain(|w| {
        w.enabled && language_scope_matches(w.language.as_deref(), context.language.as_deref())
    });

    // Tier 1: Matched Project terms claim over App, Global, and replacements.
    let mut project_claimed = HashSet::new();
    result.custom_words.retain(|word| match &word.scope {
        TermScope::Project { project_name } => {
            let scope = normalized(project_name);
            let matched = !scope.is_empty() && projects.contains(&scope);
            if matched {
                insert_claims(&mut project_claimed, word);
            }
            matched
        }
        _ => true,
    });

    // Tier 2: Matched App terms (unclaimed by Project) claim over Global and replacements.
    let by_project = |s: &str| project_claimed.contains(&normalized(s));
    let mut app_claimed = HashSet::new();
    result.custom_words.retain(|word| match &word.scope {
        TermScope::App { app_name } => {
            let scope = normalized_app_id(app_name);
            let matched = !scope.is_empty()
                && names.contains(&scope)
                && !by_project(&word.phrase)
                && !word.spoken_form.as_deref().is_some_and(by_project);
            if matched {
                insert_claims(&mut app_claimed, word);
            }
            matched
        }
        _ => true,
    });

    // Tier 3: Global terms keep anything unclaimed by Project or App.
    let claimed = |s: &str| {
        let key = normalized(s);
        project_claimed.contains(&key) || app_claimed.contains(&key)
    };
    result.custom_words.retain(|w| {
        w.scope != TermScope::Global
            || !(claimed(&w.phrase) || w.spoken_form.as_deref().is_some_and(claimed))
    });
    result
        .replacements
        .retain(|r| !claimed(&r.from) && !claimed(&r.to));
    result
}

pub(super) fn rank(settings: &WritingSettings, terms: &mut [String]) {
    let snapshot = &settings.vocabulary;
    // Value: ((scope_tier, recency + frequency, is_learned), is_fresh_unused)
    let mut scores: HashMap<String, ((u8, u32, bool), bool)> = HashMap::new();
    for word in &settings.custom_words {
        let usage = snapshot
            .usage
            .get(&vocabulary_usage::key(word))
            .copied()
            .unwrap_or_default();
        let is_fresh = usage.last_used_at.is_none() && usage.hit_count == 0;
        let recency = match usage.last_used_at {
            Some(t) => match snapshot.now.saturating_sub(t) {
                ..=604_800 => 3,
                604_801..=2_592_000 => 2,
                2_592_001..=7_776_000 => 1,
                _ => 0,
            },
            None if is_fresh => 2,
            None => 0,
        };
        let frequency = usage.hit_count.saturating_add(1).ilog2().min(3);
        let candidate = (
            (
                scope_tier(&word.scope),
                recency + frequency,
                word.source == TermSource::Learned,
            ),
            is_fresh,
        );
        let entry = scores
            .entry(normalized(&word.phrase))
            .or_insert(((0, 0, false), false));
        if candidate.0 > entry.0 {
            *entry = candidate;
        } else if candidate.0 == entry.0 {
            entry.1 &= candidate.1;
        }
    }
    let score_of = |phrase: &str| {
        // Explicit replacement targets not present in custom_words share the same
        // neutral fresh prior (recency = 2) so they tie-break consistently.
        scores
            .get(&normalized(phrase))
            .copied()
            .unwrap_or(((0, 2, false), true))
    };
    terms.sort_by_cached_key(|phrase| (std::cmp::Reverse(score_of(phrase).0), phrase.clone()));

    // Anti-starvation: after project/app-scoped terms, weave fresh unused global terms
    // deterministically into actively-used ("hot", score > 2) global terms
    // (1 fresh slot after the top 2 hottest terms, then 1 every 5th slot) so
    // newly added words are never permanently excluded by a full budget of
    // established words, while still beating stale/cool words outright.
    let scoped_end = terms.iter().take_while(|p| score_of(p).0 .0 > 0).count();
    let global = &mut terms[scoped_end..];
    let mut hot = Vec::new();
    let mut fresh = Vec::new();
    let mut cool = Vec::new();
    for term in global.iter() {
        let ((_, weight, _), is_fresh) = score_of(term);
        if is_fresh {
            fresh.push(term.clone());
        } else if weight > 2 {
            hot.push(term.clone());
        } else {
            cool.push(term.clone());
        }
    }
    if !fresh.is_empty() && !hot.is_empty() {
        let mut merged = Vec::with_capacity(global.len());
        let mut h = hot.into_iter().peekable();
        let mut f = fresh.into_iter().peekable();
        // Keep the top 2 hottest established global terms up front.
        for _ in 0..2 {
            if let Some(term) = h.next() {
                merged.push(term);
            }
        }
        while h.peek().is_some() || f.peek().is_some() {
            if let Some(term) = f.next() {
                merged.push(term);
            }
            for _ in 0..4 {
                if let Some(term) = h.next() {
                    merged.push(term);
                } else {
                    break;
                }
            }
        }
        merged.extend(cool);
        global.clone_from_slice(&merged);
    }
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
            custom_words: vec![
                word("JEV", "Jeff", Some("Slack")),
                word("MailOnly", "mail only", Some("Mail")),
            ],
            ..Default::default()
        };
        for app in [Some("Slack"), Some("Gmail"), Some("Terminal"), None] {
            settings.vocabulary.context.app_name = app.map(String::from);
            let visible = app == Some("Slack");
            let outputs = [
                compile_whisper_initial_prompt_for_settings(&settings, None).unwrap_or_default(),
                cloud_prompt(&settings, None, 672).unwrap_or_default(),
                serde_json::to_string(&compile_soniox_context(&settings, None)).unwrap(),
                compile_deepgram_keyterms(&settings, None).join(","),
                compile_openai_keywords(&settings, None).join(","),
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
                // Exact matching: "Mail"-scoped term must never leak into "Gmail".
                assert!(!output.contains("MailOnly"), "{app:?}: {output}");
                assert!(!output.to_lowercase().contains("slack"));
            }
        }
    }

    #[test]
    fn exact_app_wins_collisions_only_if_active_and_rejects_substrings() {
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
        s.custom_words[3].enabled = false;
        // "sla" is only a substring of "slack" and must NOT match; disabled "Slack" does not shadow Global.
        assert_eq!(effective_vocabulary_terms(&s, None), ["Global", "JEV"]);
        s.vocabulary.context.process_stem = Some("Terminal".into());
        s.custom_words.push(word("Bad", "Jeff", Some("Term")));
        assert_eq!(effective_vocabulary_terms(&s, None), ["Global", "JEV"]);
    }

    #[test]
    fn fresh_unused_word_beats_stale_older_words_to_avoid_starvation() {
        let now = 10_000_000i64;
        let stale = word("StaleOld", "stale", None);
        let fresh = word("BrandNew", "brand", None);
        let mut s = WritingSettings {
            custom_words: vec![stale.clone(), fresh.clone()],
            ..Default::default()
        };
        s.vocabulary.now = now;
        s.vocabulary.usage.insert(
            key(&stale),
            VocabularyUsageEntry {
                hit_count: 1,
                last_used_at: Some(now - 20_000_000), // >90 days old -> recency 0 + freq 1 = 1
            },
        );
        // BrandNew has hit_count 0, last_used_at None -> fresh prior recency 2 + freq 0 = 2 > 1.
        let mut terms = vec!["StaleOld".to_owned(), "BrandNew".to_owned()];
        rank(&s, &mut terms);
        assert_eq!(terms[0], "BrandNew");
    }

    #[test]
    fn fresh_word_is_not_starved_behind_full_budget_of_recently_used_words() {
        let now = 10_000_000i64;
        let mut custom_words: Vec<_> = (0..120)
            .map(|i| word(&format!("Established{i:03}"), &format!("est {i:03}"), None))
            .collect();
        custom_words.push(word("BrandNewWord", "brand new", None));
        let mut s = WritingSettings {
            custom_words,
            ..Default::default()
        };
        s.vocabulary.now = now;
        for w in &s.custom_words[..120] {
            s.vocabulary.usage.insert(
                key(w),
                VocabularyUsageEntry {
                    hit_count: 16,
                    last_used_at: Some(now - 60),
                },
            );
        }
        let whisper = cloud_prompt(&s, Some("en"), 672).unwrap();
        assert!(
            whisper.contains("BrandNewWord"),
            "fresh word must not starve out of 672B Whisper prompt: {whisper}"
        );
        let deepgram = compile_deepgram_keyterms(&s, Some("en"));
        assert!(
            deepgram.iter().any(|t| t == "BrandNewWord"),
            "fresh word must not starve out of Deepgram 100-term cap"
        );
    }

    #[test]
    fn wait_for_hint_wakes_when_pending_lookup_publishes() {
        let _lifecycle = crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let generation = crate::recording::queue::test_take().generation();
        // No lookup started -> returns immediately.
        crate::recording::queue::wait_for_hint(generation, std::time::Duration::from_millis(50));
        assert_eq!(crate::recording::queue::hint(generation), None);

        let settler = crate::recording::queue::begin_hint_lookup(generation).unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(10));
            crate::recording::queue::set_hint(
                generation,
                ContextHint {
                    app_name: Some("Slack".into()),
                    ..Default::default()
                },
            );
            drop(settler);
        });
        crate::recording::queue::wait_for_hint(generation, std::time::Duration::from_millis(500));
        assert_eq!(
            crate::recording::queue::hint(generation)
                .and_then(|h| h.app_name)
                .as_deref(),
            Some("Slack")
        );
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
