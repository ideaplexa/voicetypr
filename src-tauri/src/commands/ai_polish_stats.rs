//! Cached measured AI polish latency per (provider, model) derived from local history.
//! Strictly numeric/provider/model metadata — never reads or returns transcript content.
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;

use crate::commands::history_index::{compare_history_keys, HistoryIndex};

const CACHE_TTL: Duration = Duration::from_secs(5);
const MAX_HISTORY_ROWS: usize = 300;
const MAX_RUNS_PER_MODEL: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AiPolishModelStats {
    pub provider: String,
    pub model: String,
    pub avg_ms: u64,
    pub runs: u32,
    pub last_used_ms: u64,
}

struct CachedStats {
    history_generation: u64,
    created: Instant,
    stats: Vec<AiPolishModelStats>,
}

#[derive(Default)]
pub(crate) struct AiPolishStatsCache(Mutex<CacheState>);

#[derive(Default)]
struct CacheState {
    generation: u64,
    entry: Option<CachedStats>,
}

impl CacheState {
    fn get(&self, history_generation: u64, now: Instant) -> Option<Vec<AiPolishModelStats>> {
        self.entry
            .as_ref()
            .filter(|entry| {
                entry.history_generation == history_generation
                    && now.duration_since(entry.created) < CACHE_TTL
            })
            .map(|entry| entry.stats.clone())
    }

    fn insert(&mut self, generation: u64, history_generation: u64, stats: Vec<AiPolishModelStats>) {
        // An invalidation during the scan must not repopulate the cache with stale data.
        if generation == self.generation {
            self.entry = Some(CachedStats {
                history_generation,
                created: Instant::now(),
                stats,
            });
        }
    }

    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.entry = None;
    }
}

pub(crate) fn invalidate(app: &AppHandle) {
    if let Some(cache) = app.try_state::<AiPolishStatsCache>() {
        cache.0.lock().invalidate();
    }
}

fn parse_key_epoch_ms(key: &str) -> u64 {
    chrono::DateTime::parse_from_rfc3339(key)
        .ok()
        .map(|ts| ts.timestamp_millis().max(0) as u64)
        .unwrap_or(0)
}

#[derive(Default)]
struct ModelAccumulator {
    total_ms: u128,
    runs: u32,
    last_used_ms: u64,
}

/// Compute recent average polish durations from newest-first history keys.
/// Scans at most `MAX_HISTORY_ROWS` rows and averages up to `MAX_RUNS_PER_MODEL`
/// successful runs (`writing.ai_applied == true`) per `(provider, model)`.
pub(crate) fn compute_polish_stats<F>(
    newest_first_keys: &[String],
    mut get_entry: F,
) -> Vec<AiPolishModelStats>
where
    F: FnMut(&str) -> Option<Value>,
{
    let mut accumulators: HashMap<(String, String), ModelAccumulator> = HashMap::new();

    for key in newest_first_keys.iter().take(MAX_HISTORY_ROWS) {
        let Some(value) = get_entry(key) else {
            continue;
        };
        if !value.is_object()
            || value
                .get("status")
                .is_some_and(|status| status.as_str() != Some("completed"))
        {
            continue;
        }
        let Some(writing) = value.get("writing") else {
            continue;
        };
        if writing.get("ai_applied").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let Some(duration_ms) = writing
            .get("stage_timings")
            .and_then(|st| st.get("ai_polish_ms"))
            .and_then(Value::as_u64)
        else {
            continue;
        };
        let Some(provider) = writing
            .get("ai_provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let raw_model = writing
            .get("ai_model")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let is_agent_cli = crate::ai::catalog::runtime_kind(provider) == Some("agent_cli");
        if raw_model.is_empty() && !is_agent_cli {
            continue;
        }
        let model = raw_model;

        let acc = accumulators
            .entry((provider.to_string(), model.to_string()))
            .or_default();
        if acc.runs as usize >= MAX_RUNS_PER_MODEL {
            continue;
        }
        if acc.runs == 0 {
            acc.last_used_ms = parse_key_epoch_ms(key);
        }
        acc.total_ms = acc.total_ms.saturating_add(u128::from(duration_ms));
        acc.runs += 1;
    }

    let mut stats: Vec<AiPolishModelStats> = accumulators
        .into_iter()
        .map(|((provider, model), acc)| {
            let count = u128::from(acc.runs);
            let avg_ms = ((acc.total_ms + count / 2) / count) as u64;
            AiPolishModelStats {
                provider,
                model,
                avg_ms,
                runs: acc.runs,
                last_used_ms: acc.last_used_ms,
            }
        })
        .collect();

    stats.sort_unstable_by(|a, b| {
        b.last_used_ms
            .cmp(&a.last_used_ms)
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.model.cmp(&b.model))
    });
    stats
}

#[tauri::command]
pub async fn get_ai_polish_stats(app: AppHandle) -> Result<Vec<AiPolishModelStats>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let history_generation = app
            .try_state::<HistoryIndex>()
            .map(|index| index.generation())
            .unwrap_or(0);
        let cache = app.state::<AiPolishStatsCache>();
        let generation = {
            let state = cache.0.lock();
            if let Some(stats) = state.get(history_generation, Instant::now()) {
                return Ok(stats);
            }
            state.generation
        };
        let store = app
            .store("transcriptions")
            .map_err(|_| "Unable to read polish history".to_string())?;
        let keys = match app.try_state::<HistoryIndex>() {
            Some(index) => index.page(
                store.length(),
                |key| store.has(key),
                || store.keys(),
                MAX_HISTORY_ROWS,
            ),
            None => {
                let mut keys = store.keys();
                keys.sort_unstable_by(|a, b| compare_history_keys(a, b));
                keys.truncate(MAX_HISTORY_ROWS);
                keys
            }
        };
        let stats = compute_polish_stats(&keys, |key| store.get(key));
        cache
            .0
            .lock()
            .insert(generation, history_generation, stats.clone());
        Ok(stats)
    })
    .await
    .map_err(|_| "Unable to compute polish statistics".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(
        provider: &str,
        model: &str,
        ai_applied: bool,
        ms: Option<u64>,
        status: &str,
    ) -> Value {
        let mut stage_timings = serde_json::Map::new();
        stage_timings.insert("deterministic_ms".to_string(), json!(5));
        if let Some(ms) = ms {
            stage_timings.insert("ai_polish_ms".to_string(), json!(ms));
        }
        json!({
            "text": "sensitive transcript must never leak",
            "status": status,
            "writing": {
                "ai_applied": ai_applied,
                "ai_provider": provider,
                "ai_model": model,
                "stage_timings": Value::Object(stage_timings),
                "context_hint": {
                    "window_title": "secret window",
                    "process_path": "/secret/path"
                }
            }
        })
    }

    fn key_at(seconds_ago: i64) -> String {
        let base = chrono::DateTime::parse_from_rfc3339("2026-10-10T12:00:00Z").unwrap();
        (base - chrono::Duration::seconds(seconds_ago)).to_rfc3339()
    }

    #[test]
    fn empty_history_returns_empty_stats() {
        let stats = compute_polish_stats(&[], |_| None);
        assert!(stats.is_empty());
    }

    #[test]
    fn filters_to_successful_applied_runs_only_and_leaks_no_private_data() {
        let rows = HashMap::from([
            (
                key_at(1),
                entry("openai", "gpt-6-luna", true, Some(800), "completed"),
            ),
            (
                key_at(2),
                entry("openai", "gpt-6-luna", false, Some(9000), "completed"),
            ),
            (
                key_at(3),
                entry("openai", "gpt-6-luna", true, Some(5000), "failed"),
            ),
            (
                key_at(4),
                entry("openai", "gpt-6-luna", true, None, "completed"),
            ),
            (
                key_at(5),
                entry("", "gpt-6-luna", true, Some(400), "completed"),
            ),
            (
                key_at(6),
                entry("openai", " ", true, Some(400), "completed"),
            ),
            (
                key_at(7),
                entry("openai", "gpt-6-luna", true, Some(1000), "completed"),
            ),
        ]);
        let mut keys: Vec<String> = rows.keys().cloned().collect();
        keys.sort_unstable_by(|a, b| compare_history_keys(a, b));

        let stats = compute_polish_stats(&keys, |k| rows.get(k).cloned());
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].provider, "openai");
        assert_eq!(stats[0].model, "gpt-6-luna");
        assert_eq!(stats[0].runs, 2);
        assert_eq!(stats[0].avg_ms, 900);
        assert_eq!(stats[0].last_used_ms, parse_key_epoch_ms(&key_at(1)));

        let serialized = serde_json::to_string(&stats).unwrap();
        assert!(!serialized.contains("sensitive"));
        assert!(!serialized.contains("secret"));
    }

    #[test]
    fn averages_only_newest_five_runs_per_provider_model() {
        let mut rows = HashMap::new();
        for i in 0..7 {
            // Newest 5 (i=0..5) are 1000ms each; older 2 (i=5,6) are 10000ms.
            let ms = if i < 5 { 1000 } else { 10_000 };
            rows.insert(
                key_at(i),
                entry("anthropic", "claude-haiku-5-5", true, Some(ms), "completed"),
            );
        }
        rows.insert(
            key_at(10),
            entry("pi", "openai/gpt-6-luna", true, Some(6400), "completed"),
        );

        let mut keys: Vec<String> = rows.keys().cloned().collect();
        keys.sort_unstable_by(|a, b| compare_history_keys(a, b));

        let stats = compute_polish_stats(&keys, |k| rows.get(k).cloned());
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0].provider, "anthropic");
        assert_eq!(stats[0].runs, 5);
        assert_eq!(stats[0].avg_ms, 1000);
        assert_eq!(stats[1].provider, "pi");
        assert_eq!(stats[1].runs, 1);
        assert_eq!(stats[1].avg_ms, 6400);
    }

    #[test]
    fn caps_scan_at_newest_300_rows() {
        let mut rows = HashMap::new();
        for i in 0..305 {
            if i < 300 {
                rows.insert(
                    key_at(i),
                    entry("openai", "gpt-6-luna", true, Some(500), "completed"),
                );
            } else {
                // Past the 300-row cap: must be ignored.
                rows.insert(
                    key_at(i),
                    entry(
                        "gemini",
                        "gemini-3.5-flash-lite",
                        true,
                        Some(700),
                        "completed",
                    ),
                );
            }
        }
        let mut keys: Vec<String> = rows.keys().cloned().collect();
        keys.sort_unstable_by(|a, b| compare_history_keys(a, b));

        let stats = compute_polish_stats(&keys, |k| rows.get(k).cloned());
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].provider, "openai");
        assert_eq!(stats[0].runs, 5);
    }

    #[test]
    fn cache_invalidates_on_history_generation_bump_and_ttl() {
        let index = HistoryIndex::default();
        let initial_gen = index.generation();
        let mut cache = CacheState::default();
        let sample = vec![AiPolishModelStats {
            provider: "openai".into(),
            model: "gpt-6-luna".into(),
            avg_ms: 800,
            runs: 3,
            last_used_ms: 123,
        }];

        cache.insert(0, initial_gen, sample.clone());
        let created = cache.entry.as_ref().unwrap().created;
        assert!(cache.get(initial_gen, created).is_some());
        assert!(cache.get(initial_gen, created + CACHE_TTL).is_none());

        index.insert(&key_at(0));
        assert_ne!(index.generation(), initial_gen);
        assert!(cache.get(index.generation(), created).is_none());

        // Event invalidation drops entry and blocks stale writer from repopulating.
        cache.invalidate();
        cache.insert(0, index.generation(), sample.clone());
        assert!(cache.get(index.generation(), Instant::now()).is_none());

        cache.insert(1, index.generation(), sample);
        assert!(cache.get(index.generation(), Instant::now()).is_some());
    }

    #[test]
    fn aggregates_agent_cli_default_runs_when_ai_model_is_omitted_or_empty() {
        let omitted_pi = json!({
            "status": "completed",
            "writing": {
                "ai_applied": true,
                "ai_provider": "pi",
                "stage_timings": { "deterministic_ms": 4, "ai_polish_ms": 6200 }
            }
        });
        let empty_pi = entry("pi", "", true, Some(6600), "completed");
        let omitted_cloud = json!({
            "status": "completed",
            "writing": {
                "ai_applied": true,
                "ai_provider": "openai",
                "stage_timings": { "deterministic_ms": 4, "ai_polish_ms": 700 }
            }
        });
        let rows = HashMap::from([
            (key_at(1), omitted_pi),
            (key_at(2), empty_pi),
            (key_at(3), omitted_cloud),
        ]);
        let mut keys: Vec<String> = rows.keys().cloned().collect();
        keys.sort_unstable_by(|a, b| compare_history_keys(a, b));

        let stats = compute_polish_stats(&keys, |k| rows.get(k).cloned());
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].provider, "pi");
        assert_eq!(stats[0].model, "");
        assert_eq!(stats[0].runs, 2);
        assert_eq!(stats[0].avg_ms, 6400);
    }
}
