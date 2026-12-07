use chrono::{DateTime, Utc};
use serde_json::Value;
use std::sync::Arc;
use tauri_plugin_store::StoreExt;

// Minimal replacement for tauri-plugin-cache with TTL support using tauri-plugin-store

#[derive(Clone, Debug, Default)]
#[allow(dead_code)]
pub struct SetItemOptions {
    pub ttl: Option<u64>,                   // seconds
    pub compress: Option<bool>,             // ignored
    pub compression_method: Option<String>, // ignored
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CacheEnvelope {
    #[serde(default)]
    __meta: Meta,
    data: Value,
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Meta {
    #[serde(default)]
    cached_at: Option<DateTime<Utc>>, // RFC3339
    #[serde(default)]
    ttl: Option<u64>, // seconds
}

/// The licence cache file ("cache"). Every read and write goes through one
/// handle, opened where a licence check or change starts.
pub struct LicenseCache<R: tauri::Runtime> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> LicenseCache<R> {
    pub fn open(app: &tauri::AppHandle<R>) -> Self {
        Self { app: app.clone() }
    }

    fn store(&self) -> Result<Arc<tauri_plugin_store::Store<R>>, String> {
        self.app.store("cache").map_err(|e| e.to_string())
    }

    pub fn get(&self, key: &str) -> Result<Option<Value>, String> {
        let store = self.store()?;
        if let Some(v) = store.get(key) {
            // Try to interpret as envelope first
            if let Ok(env) = serde_json::from_value::<CacheEnvelope>(v.clone()) {
                if let Some(ttl) = env.__meta.ttl {
                    if let Some(cached_at) = env.__meta.cached_at {
                        let age = Utc::now().signed_duration_since(cached_at).num_seconds();
                        if age >= ttl as i64 {
                            // Expired – delete and return None
                            store.delete(key);
                            let _ = store.save();
                            return Ok(None);
                        }
                    }
                }
                return Ok(Some(env.data));
            }
            // Fallback: legacy raw value
            return Ok(Some(v));
        }
        Ok(None)
    }

    pub fn set(
        &self,
        key: &str,
        value: Value,
        options: Option<SetItemOptions>,
    ) -> Result<(), String> {
        let opts = options.unwrap_or_default();
        let env = CacheEnvelope {
            __meta: Meta {
                cached_at: Some(Utc::now()),
                ttl: opts.ttl,
            },
            data: value,
        };
        let store = self.store()?;
        store.set(key, serde_json::to_value(env).unwrap_or(Value::Null));
        store.save().map_err(|e| e.to_string())
    }

    /// Replaces an entry's data, keeping when it was cached and its TTL.
    pub fn replace_data(&self, key: &str, value: Value) -> Result<(), String> {
        let store = self.store()?;
        let replaced = match store
            .get(key)
            .and_then(|v| serde_json::from_value::<CacheEnvelope>(v).ok())
        {
            Some(env) => serde_json::to_value(CacheEnvelope {
                __meta: env.__meta,
                data: value,
            })
            .unwrap_or(Value::Null),
            None => value,
        };
        store.set(key, replaced);
        store.save().map_err(|e| e.to_string())
    }

    pub fn remove(&self, key: &str) -> Result<(), String> {
        let store = self.store()?;
        store.delete(key);
        store.save().map_err(|e| e.to_string())
    }
}
