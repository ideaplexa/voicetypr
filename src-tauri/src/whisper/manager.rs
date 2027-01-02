use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use crate::model_lifecycle::{
    ModelLifecycle, ModelSuccessor, PARAKEET_ULTRA_SUCCESSOR, WHISPER_TURBO_SUCCESSOR,
};

mod download;
#[cfg(test)]
mod listing_tests;
mod turbo;

pub(crate) const MULTILINGUAL_SMALL: &str = "small";
pub(crate) const MULTILINGUAL_SMALL_SIZE: u64 = 487_601_967;

// Type-safe size validation
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // Field accessed through as_bytes() in tests
pub struct ModelSize(u64);

impl ModelSize {
    const MAX_MODEL_SIZE: u64 = 3584 * 1024 * 1024; // 3.5GB max
    const MIN_MODEL_SIZE: u64 = 10 * 1024 * 1024; // 10MB min (reasonable for smallest model)

    pub fn new(size: u64) -> Result<Self, String> {
        if size < Self::MIN_MODEL_SIZE {
            return Err(format!(
                "Model size {} bytes ({:.1}MB) is too small. Minimum size is 10MB",
                size,
                size as f64 / 1024.0 / 1024.0
            ));
        }
        if size > Self::MAX_MODEL_SIZE {
            return Err(format!(
                "Model size {} bytes ({:.1}GB) exceeds maximum allowed size of 3.5GB",
                size,
                size as f64 / 1024.0 / 1024.0 / 1024.0
            ));
        }
        Ok(ModelSize(size))
    }

    #[cfg(test)]
    pub fn as_bytes(&self) -> u64 {
        self.0
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ModelInfo {
    pub name: String,
    pub display_name: String,
    pub size: u64,
    pub url: String,
    pub sha256: String,
    pub downloaded: bool,
    pub speed_score: u8,    // 1-10, 10 being fastest
    pub accuracy_score: u8, // 1-10, 10 being most accurate
    pub recommended: bool,  // Whether this model is recommended
    pub lifecycle: ModelLifecycle,
    pub successor: Option<ModelSuccessor>,
}

impl ModelInfo {
    /// Validate and get size as ModelSize
    pub fn validated_size(&self) -> Result<ModelSize, String> {
        ModelSize::new(self.size)
    }
}

pub struct WhisperManager {
    models_dir: PathBuf,
    models: HashMap<String, ModelInfo>,
}

pub type ActiveDownloads = Mutex<HashMap<String, Arc<AtomicBool>>>;

/// Lifecycle of a Whisper catalog model on one platform. Pure so both platforms
/// are testable. Only Apple Silicon Macs retire Small (English) and leave Base
/// (English) soon, because Parakeet covers that tier there; Intel Macs have no
/// Parakeet and keep both listed. Large v3 leaves soon everywhere.
pub(crate) fn lifecycle_for(name: &str, os: &str, arch: &str) -> ModelLifecycle {
    match name {
        "large-v3" => ModelLifecycle::LeavingSoon,
        "base.en" if (os, arch) == ("macos", "aarch64") => ModelLifecycle::LeavingSoon,
        "small.en" if (os, arch) == ("macos", "aarch64") => ModelLifecycle::Retired,
        _ => ModelLifecycle::Active,
    }
}

/// The replacement offered for a leaving-soon Whisper model on one platform.
pub(crate) fn successor_for(name: &str, os: &str, arch: &str) -> Option<ModelSuccessor> {
    match name {
        "large-v3" => Some(WHISPER_TURBO_SUCCESSOR),
        "base.en" if (os, arch) == ("macos", "aarch64") => Some(PARAKEET_ULTRA_SUCCESSOR),
        _ => None,
    }
}

/// The file in the models folder that holds `model`.
fn file_name(model: &ModelInfo) -> String {
    turbo::file_name(model).map_or_else(|| format!("{}.bin", model.name), str::to_string)
}

impl WhisperManager {
    /// Validate model name to prevent path traversal and ensure it's a known model
    fn is_valid_model_name(&self, model_name: &str) -> bool {
        // First check if it's a known model
        if !self.models.contains_key(model_name) {
            return false;
        }

        // Additional safety check for path traversal
        if model_name.contains('/') || model_name.contains('\\') || model_name.contains("..") {
            return false;
        }

        // Only allow alphanumeric, dash, underscore, and dot
        model_name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '.')
    }

    pub fn new(models_dir: PathBuf) -> Self {
        Self::new_for_platform(models_dir, std::env::consts::OS, std::env::consts::ARCH)
    }

    pub(crate) fn new_for_platform(models_dir: PathBuf, os: &str, arch: &str) -> Self {
        let mut models = HashMap::new();

        // Define available models from the pinned Hugging Face whisper.cpp snapshot.
        // URLs are pinned to an immutable revision so catalog size and checksum metadata
        // remain stable across releases.

        // HF LFS SHA256 checksums; field name retained for API compatibility.

        models.insert(
            "base.en".to_string(),
            ModelInfo {
                name: "base.en".to_string(),
                display_name: "Base (English)".to_string(),
                size: 147_964_211,
                url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-base.en.bin"
                    .to_string(),
                sha256: "a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002"
                    .to_string(),
                downloaded: false,
                speed_score: 8,    // Very fast
                accuracy_score: 5, // Basic accuracy
                recommended: false,
                lifecycle: lifecycle_for("base.en", os, arch),
                successor: successor_for("base.en", os, arch),
            },
        );

        models.insert(
            "large-v3".to_string(),
            ModelInfo {
                name: "large-v3".to_string(),
                display_name: "Large v3".to_string(),
                size: 3_095_033_483,
                url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-large-v3.bin"
                    .to_string(),
                sha256: "64d182b440b98d5203c4f9bd541544d84c605196c4f7b845dfa11fb23594d1e2"
                    .to_string(),
                downloaded: false,
                speed_score: 2,    // Slowest
                accuracy_score: 9, // Best accuracy
                recommended: false, // Leaving soon; never preferred for auto-selection
                lifecycle: lifecycle_for("large-v3", os, arch),
                successor: successor_for("large-v3", os, arch),
            },
        );

        models.insert(turbo::TURBO.to_string(), turbo::catalog_entry());

        models.insert(
            "small.en".to_string(),
            ModelInfo {
                name: "small.en".to_string(),
                display_name: "Small (English)".to_string(),
                size: 487_614_201,
                url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small.en.bin"
                    .to_string(),
                sha256: "c6138d6d58ecc8322097e0f987c32f1be8bb0a18532a3f88f734d1bbf9c41e5d"
                    .to_string(),
                downloaded: false,
                speed_score: 7,    // Fast for English-only
                accuracy_score: 6, // Good accuracy for English
                recommended: false,
                lifecycle: lifecycle_for("small.en", os, arch),
                successor: successor_for("small.en", os, arch),
            },
        );

        if (os, arch) == ("windows", "x86_64") {
            models.insert(
                MULTILINGUAL_SMALL.to_string(),
                ModelInfo {
                    name: MULTILINGUAL_SMALL.to_string(),
                    display_name: "Small (Multilingual)".to_string(),
                    size: MULTILINGUAL_SMALL_SIZE,
                    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small.bin"
                        .to_string(),
                    sha256: "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b"
                        .to_string(),
                    downloaded: false,
                    speed_score: 7,
                    accuracy_score: 6,
                    recommended: false,
                    lifecycle: ModelLifecycle::Active,
                    successor: None,
                },
            );
        }

        let mut manager = Self { models_dir, models };
        manager.check_downloaded_models();
        manager
    }

    fn check_downloaded_models(&mut self) {
        // Check each known model directly instead of scanning directory
        for (model_name, model_info) in self.models.iter_mut() {
            turbo::resolve(model_info, &self.models_dir);
            let model_path = self.models_dir.join(file_name(model_info));
            let exists = model_path.exists();

            if exists {
                // Double-check with metadata to ensure file is actually accessible
                if let Ok(metadata) = std::fs::metadata(&model_path) {
                    let file_size = metadata.len();
                    let expected_size = model_info.size;

                    if file_size == expected_size {
                        model_info.downloaded = true;
                    } else if file_size > 0 {
                        log::warn!("[check_downloaded_models] Model '{}' exists but has wrong size: {} bytes (expected: {} bytes)",
                            model_name, file_size, expected_size);
                        model_info.downloaded = false;
                    } else {
                        log::warn!(
                            "[check_downloaded_models] Model '{}' exists but has 0 bytes",
                            model_name
                        );
                        model_info.downloaded = false;
                    }
                } else {
                    log::warn!(
                        "[check_downloaded_models] Model '{}' path exists but cannot read metadata",
                        model_name
                    );
                    model_info.downloaded = false;
                }
            } else {
                model_info.downloaded = false;
            }
        }
    }

    pub fn models_dir(&self) -> PathBuf {
        self.models_dir.clone()
    }

    /// Get model info needed for download (doesn't hold lock during download)
    pub fn get_model_info(&self, model_name: &str) -> Result<(ModelInfo, PathBuf), String> {
        // Use centralized validation
        if !self.is_valid_model_name(model_name) {
            return Err(format!("Invalid model name: '{}'", model_name));
        }

        let mut model = self
            .models
            .get(model_name)
            .ok_or(format!(
                "Model '{}' not found in available models",
                model_name
            ))?
            .clone();
        // The file on disk may have changed since the last status refresh.
        turbo::resolve(&mut model, &self.models_dir);

        // Validate model size before downloading
        let _ = model.validated_size()?;

        let output_path = self.models_dir.join(file_name(&model));

        Ok((model, output_path))
    }

    pub fn get_model_path(&self, model_name: &str) -> Option<PathBuf> {
        // Use centralized validation
        if !self.is_valid_model_name(model_name) {
            log::warn!("Rejected invalid model name: {}", model_name);
            return None;
        }

        let model = self.models.get(model_name)?;
        model
            .downloaded
            .then(|| self.models_dir.join(file_name(model)))
    }

    /// Catalog size of the model stored at `model_path`; `None` for any other file.
    #[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
    pub fn catalog_size(&self, model_path: &std::path::Path) -> Option<u64> {
        self.models
            .values()
            .find(|model| self.models_dir.join(file_name(model)) == model_path)
            .map(|model| model.size)
    }

    pub fn get_models_status(&self) -> HashMap<String, ModelInfo> {
        self.models.clone()
    }

    /// Catalog entries to show in the model list: active rows for everyone,
    /// leaving-soon and retired rows only when complete files are installed.
    pub fn get_listed_models(&self) -> HashMap<String, ModelInfo> {
        self.models
            .iter()
            .filter(|(_, info)| info.lifecycle.listed(info.downloaded))
            .map(|(name, info)| (name.clone(), info.clone()))
            .collect()
    }

    /// Bytes of the update offered over an installed older file, if any.
    pub fn update_size(&self, model_name: &str) -> Option<u64> {
        self.models
            .get(model_name)
            .and_then(|info| turbo::update_size(info, &self.models_dir))
    }

    /// What a download should install. When Turbo still has a legacy f16 file,
    /// an update targets the 8-bit file explicitly so the swap can free it;
    /// every other download resolves to the model's current file.
    pub fn get_download_info(&self, model_name: &str) -> Result<(ModelInfo, PathBuf), String> {
        if self
            .models
            .get(model_name)
            .is_some_and(|info| turbo::update_size(info, &self.models_dir).is_some())
        {
            return Ok((
                turbo::catalog_entry(),
                self.models_dir.join(turbo::q8_file_name()),
            ));
        }
        self.get_model_info(model_name)
    }

    pub fn get_models_status_mut(&mut self) -> &mut HashMap<String, ModelInfo> {
        &mut self.models
    }

    /// Check if any models are downloaded (efficient, no cloning)
    pub fn has_downloaded_models(&self) -> bool {
        self.models.values().any(|info| info.downloaded)
    }

    /// Get the name of the first downloaded model (for auto-selection)
    pub fn get_first_downloaded_model(&self) -> Option<String> {
        // Prefer recommended models first, then by speed score
        self.models
            .values()
            .filter(|info| info.downloaded)
            .max_by_key(|info| (info.recommended as u8, info.speed_score))
            .map(|info| info.name.clone())
    }

    /// Get list of downloaded model names (efficient, minimal allocation)
    pub fn get_downloaded_model_names(&self) -> Vec<String> {
        self.models
            .iter()
            .filter(|(_, info)| info.downloaded)
            .map(|(name, _)| name.clone())
            .collect()
    }

    pub fn refresh_downloaded_status(&mut self) {
        // Reset all to not downloaded
        for model in self.models.values_mut() {
            model.downloaded = false;
        }

        // Check again
        self.check_downloaded_models();

        let n_downloaded = self.models.values().filter(|m| m.downloaded).count();
        log::debug!(
            "whisper model status: {}/{} downloaded",
            n_downloaded,
            self.models.len()
        );
    }

    /// Returns the names of downloaded model files that are recognized by the manager.
    /// Status is based on the exact-size checks populated by refresh/check, not existence alone.
    pub fn list_downloaded_files(&self) -> Vec<String> {
        self.models
            .iter()
            .filter(|(_, info)| info.downloaded)
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Delete a model file from disk and refresh the downloaded status map.
    pub fn delete_model_file(&mut self, model_name: &str) -> Result<(), String> {
        // Use centralized validation
        if !self.is_valid_model_name(model_name) {
            return Err(format!("Invalid model name: '{}'", model_name));
        }

        // Turbo may have either or both final files plus interrupted staging
        // partials; remove every matching artifact so delete leaves nothing behind.
        let mut files = vec![format!("{model_name}.bin")];
        if model_name == turbo::TURBO {
            files = turbo::removable_file_names().map(str::to_string).to_vec();
        }
        files.retain(|file| self.models_dir.join(file).exists());
        if files.is_empty() {
            return Err("Model file not found".to_string());
        }
        let removed = files
            .iter()
            .try_for_each(|file| std::fs::remove_file(self.models_dir.join(file)));

        // Refresh even after a partial failure, so status matches the disk.
        self.refresh_downloaded_status();
        removed.map_err(|e| e.to_string())
    }

    /// Calculate a balanced performance score (combines speed and accuracy)
    #[allow(dead_code)]
    pub fn calculate_balanced_score(speed: u8, accuracy: u8) -> f32 {
        // Weighted average: 40% speed, 60% accuracy
        // Most users want accuracy but also care about speed
        (speed as f32 * 0.4 + accuracy as f32 * 0.6) / 10.0 * 100.0
    }

    /// Get model names ordered by size (smallest to largest)
    pub fn get_models_by_size(&self) -> Vec<String> {
        let mut models: Vec<(&String, &ModelInfo)> = self.models.iter().collect();
        models.sort_by_key(|(_, info)| info.size);
        models.into_iter().map(|(name, _)| name.clone()).collect()
    }

    /// Get models sorted by a specific metric
    #[allow(dead_code)]
    pub fn get_models_sorted(&self, sort_by: &str) -> Vec<(String, ModelInfo)> {
        let mut models: Vec<(String, ModelInfo)> = self
            .models
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        match sort_by {
            "speed" => {
                models.sort_by_key(|(_, info)| std::cmp::Reverse(info.speed_score));
            }
            "accuracy" => {
                models.sort_by_key(|(_, info)| std::cmp::Reverse(info.accuracy_score));
            }
            "balanced" => {
                models.sort_by(|a, b| {
                    let score_a =
                        Self::calculate_balanced_score(a.1.speed_score, a.1.accuracy_score);
                    let score_b =
                        Self::calculate_balanced_score(b.1.speed_score, b.1.accuracy_score);
                    score_b
                        .partial_cmp(&score_a)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            "size" => {
                models.sort_by_key(|(_, info)| info.size);
            }
            _ => {
                // Default: sort by balanced score
                models.sort_by(|a, b| {
                    let score_a =
                        Self::calculate_balanced_score(a.1.speed_score, a.1.accuracy_score);
                    let score_b =
                        Self::calculate_balanced_score(b.1.speed_score, b.1.accuracy_score);
                    score_b
                        .partial_cmp(&score_a)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
        }

        models
    }

    /// Clear all downloaded models and reset the manager state
    pub fn clear_all(&mut self) {
        // This resets the manager to a fresh state
        // The actual deletion of model files is handled by the reset command
        log::info!("Clearing WhisperManager state");
    }

    #[cfg(test)]
    pub fn new_for_test(models_dir: PathBuf) -> Self {
        let mut models = HashMap::new();

        // Create test models with small sizes
        models.insert(
            "base.en".to_string(),
            ModelInfo {
                name: "base.en".to_string(),
                display_name: "Base (English)".to_string(),
                size: 1024, // 1KB for tests
                url: "https://test.example.com/base.en.bin".to_string(),
                sha256: "test_hash".to_string(),
                downloaded: false,
                speed_score: 8,
                accuracy_score: 5,
                recommended: false,
                lifecycle: ModelLifecycle::Active,
                successor: None,
            },
        );

        models.insert(
            "large-v3".to_string(),
            ModelInfo {
                name: "large-v3".to_string(),
                display_name: "Large v3".to_string(),
                size: 2048, // 2KB for tests
                url: "https://test.example.com/large-v3.bin".to_string(),
                sha256: "test_hash_v3".to_string(),
                downloaded: false,
                speed_score: 2,
                accuracy_score: 9,
                recommended: true,
                lifecycle: ModelLifecycle::Active,
                successor: None,
            },
        );

        let mut manager = Self { models, models_dir };
        manager.check_downloaded_models();
        manager
    }
}
