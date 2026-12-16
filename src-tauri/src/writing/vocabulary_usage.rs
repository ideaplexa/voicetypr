//! Only opaque identities and counters live here. Settings saves never write this store.
use super::{CustomWord, TermScope};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};
use tauri_plugin_store::StoreExt;

const STORE: &str = "vocabulary_usage";
static LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Default, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct VocabularyUsageEntry {
    pub hit_count: u32,
    pub last_used_at: Option<i64>,
}
pub(super) type Usage = HashMap<String, VocabularyUsageEntry>;

pub(super) fn key(word: &CustomWord) -> String {
    let scope = match &word.scope {
        TermScope::Global => String::new(),
        TermScope::App { app_name } => format!("app:{}", app_name.trim().to_lowercase()),
    };
    format!(
        "{:x}",
        Sha256::digest(format!("{scope}\0{}", word.phrase.trim().to_lowercase()))
    )
}

pub(super) fn hits(settings: &super::WritingSettings, text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let mut keys = HashSet::new();
    for word in &settings.custom_words {
        let term = word.phrase.trim().to_lowercase();
        if !term.is_empty()
            && lower.match_indices(&term).any(|(i, _)| {
                let boundary = |c: char| !c.is_alphanumeric() && c != '_';
                lower[..i].chars().next_back().is_none_or(boundary)
                    && lower[i + term.len()..].chars().next().is_none_or(boundary)
            })
        {
            keys.insert(key(word));
        }
    }
    keys.into_iter().collect()
}

fn transaction<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    change: Option<impl FnOnce(&mut Usage)>,
) -> Result<Usage, String> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let store = app
        .store(STORE)
        .map_err(|_| "Cannot open vocabulary usage")?;
    let mut usage: Usage = store
        .get("entries")
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| "Cannot read vocabulary usage")?
        .unwrap_or_default();
    if let Some(change) = change {
        change(&mut usage);
        store.set("entries", serde_json::json!(&usage));
        store.save().map_err(|_| "Cannot save vocabulary usage")?;
    }
    Ok(usage)
}
pub(super) fn read<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Result<Usage, String> {
    transaction(app, None::<fn(&mut Usage)>)
}
pub(crate) fn record<R: tauri::Runtime>(app: &tauri::AppHandle<R>, keys: Vec<String>) {
    if keys.is_empty() {
        return;
    }
    if transaction(
        app,
        Some(|usage: &mut Usage| {
            let now = chrono::Utc::now().timestamp();
            for key in keys {
                let entry = usage.entry(key).or_default();
                entry.hit_count = entry.hit_count.saturating_add(1);
                entry.last_used_at = Some(now);
            }
        }),
    )
    .is_err()
    {
        log::warn!("Could not update vocabulary usage");
    }
}

#[tauri::command]
pub fn get_vocabulary_usage(
    app: tauri::AppHandle,
    words: Vec<CustomWord>,
) -> Result<Vec<VocabularyUsageEntry>, String> {
    let usage = read(&app)?;
    Ok(words
        .iter()
        .map(|word| usage.get(&key(word)).copied().unwrap_or_default())
        .collect())
}

#[tauri::command]
pub fn reset_vocabulary_usage(app: tauri::AppHandle) -> Result<(), String> {
    transaction(&app, Some(Usage::clear)).map(drop)
}
