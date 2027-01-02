use super::{ActiveDownloads, ModelInfo, ModelSize, WhisperManager};
use futures_util::StreamExt;
use reqwest;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::fs;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;

// Match the Windows Parakeet downloader's per-network-operation stall window.
const DOWNLOAD_STALL: Duration = Duration::from_secs(30);

impl WhisperManager {
    /// Download a model file (should be called without holding the manager lock)
    pub async fn download_model_file(
        model_info: &ModelInfo,
        output_path: &PathBuf,
        models_dir: &PathBuf,
        active_downloads: Option<&ActiveDownloads>,
        progress_callback: impl Fn(u64, u64),
    ) -> Result<(), String> {
        let lock_downloads = || {
            active_downloads
                .map(|downloads| {
                    downloads
                        .lock()
                        .map_err(|_| "Failed to access download tracking")
                })
                .transpose()
        };
        let cancel_flag = lock_downloads()?
            .map(|downloads| {
                downloads
                    .get(&model_info.name)
                    .cloned()
                    .ok_or("Download cancelled by user")
            })
            .transpose()?;

        log::info!("Downloading model {}", model_info.name);

        log::debug!("Model URL: {}", model_info.url);
        log::debug!("Model size: {} bytes", model_info.size);

        // Create models directory if it doesn't exist
        fs::create_dir_all(models_dir)
            .await
            .map_err(|e| format!("Failed to create models directory: {}", e))?;

        let staging = output_path.with_extension("bin.partial");
        match fs::remove_file(&staging).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Cannot clear interrupted Whisper download: {e}")),
        }

        if output_path.exists() {
            if let Ok(metadata) = fs::metadata(&output_path).await {
                let file_size = metadata.len();
                let expected_size = model_info.size;

                if file_size == expected_size {
                    log::info!(
                        "Model '{}' already exists with exact expected size. Verifying checksum before accepting.",
                        model_info.name
                    );
                    Self::verify_model_checksum(model_info, output_path).await?;
                    super::turbo::retire_legacy_after_swap(model_info, models_dir);
                    return Ok(());
                }

                fs::remove_file(output_path)
                    .await
                    .map_err(|e| format!("Failed to remove stale/corrupt model file: {e}"))?;
            }
        }

        // Download the model
        let client = reqwest::Client::new();
        let response = tokio::time::timeout(DOWNLOAD_STALL, client.get(&model_info.url).send())
            .await
            .map_err(|_| {
                "Whisper download stalled. Check your connection and try again.".to_string()
            })?
            .and_then(reqwest::Response::error_for_status)
            .map_err(|e| e.to_string())?;

        let total_size = response.content_length().unwrap_or(model_info.size);

        // Validate reported size matches expected size (allow 10% variance for compression)
        let size_variance =
            (total_size as f64 - model_info.size as f64).abs() / model_info.size as f64;
        if size_variance > 0.1 {
            return Err(format!(
                "Model size mismatch: expected {} bytes, server reports {} bytes ({}% difference)",
                model_info.size,
                total_size,
                (size_variance * 100.0) as u32
            ));
        }

        // Validate the total size is within our limits
        let _ = ModelSize::new(total_size)?;

        let file = fs::File::create_new(&staging)
            .await
            .map_err(|e| e.to_string())?;
        let pending = tempfile::TempPath::try_from_path(&staging).map_err(|e| e.to_string())?;
        let mut file = file;
        let cancelled = || {
            cancel_flag
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Relaxed))
        };

        let mut downloaded: u64 = 0;
        let mut stream = response.bytes_stream();
        let mut last_progress_update = 0u64;
        let update_threshold = total_size / 100; // Update every 1%

        let mut deadline = tokio::time::Instant::now() + DOWNLOAD_STALL;
        loop {
            let chunk = match tokio::time::timeout_at(deadline, stream.next()).await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(_) => {
                    return Err(
                        "Whisper download stalled. Check your connection and try again."
                            .to_string(),
                    );
                }
            };
            // Check for cancellation
            if cancelled() {
                return Err("Download cancelled by user".to_string());
            }

            let chunk = chunk.map_err(|e| e.to_string())?;
            if !chunk.is_empty() {
                deadline = tokio::time::Instant::now() + DOWNLOAD_STALL;
            }

            // Prevent downloading more than expected (with 1% tolerance)
            if downloaded + chunk.len() as u64 > (total_size as f64 * 1.01) as u64 {
                return Err(format!(
                    "Download exceeded expected size: downloaded {} bytes, expected {} bytes",
                    downloaded + chunk.len() as u64,
                    total_size
                ));
            }

            file.write_all(&chunk).await.map_err(|e| e.to_string())?;

            downloaded += chunk.len() as u64;

            // Only update progress every 1% to avoid flooding the UI
            if downloaded - last_progress_update >= update_threshold || downloaded == total_size {
                progress_callback(downloaded, total_size);
                last_progress_update = downloaded;
            }
        }

        if cancelled() {
            return Err("Download cancelled by user".to_string());
        }
        if downloaded != model_info.size {
            return Err(format!(
                "Model size mismatch: expected {} bytes, received {downloaded} bytes",
                model_info.size
            ));
        }

        // Ensure file is flushed to disk
        file.flush().await.map_err(|e| e.to_string())?;
        // Force OS to write to physical disk
        file.sync_all()
            .await
            .map_err(|e| format!("Failed to sync file to disk: {}", e))?;
        drop(file);

        Self::verify_model_checksum(model_info, &staging).await?;
        {
            let _publication = lock_downloads()?;
            if cancelled() {
                return Err("Download cancelled by user".to_string());
            }
            pending
                .persist_noclobber(output_path)
                .map_err(|e| format!("Cannot install Whisper model: {}", e.error))?;
        }

        super::turbo::remove_unusable_legacy(model_info, models_dir);
        super::turbo::retire_legacy_after_swap(model_info, models_dir);

        // Also sync the parent directory to ensure directory entry is visible
        if let Some(parent) = output_path.parent() {
            if let Ok(dir) = std::fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }

        Ok(())
    }

    pub(crate) async fn verify_model_checksum(
        model_info: &ModelInfo,
        output_path: &PathBuf,
    ) -> Result<(), String> {
        if !model_info.sha256.is_empty() {
            log::info!("Verifying model checksum...");
            match model_info.sha256.len() {
                40 => {
                    // SHA1 checksum (legacy from whisper.cpp)
                    Self::verify_sha1_checksum(output_path, &model_info.sha256).await?;
                }
                64 => {
                    // SHA256 checksum (preferred)
                    Self::verify_sha256_checksum(output_path, &model_info.sha256).await?;
                }
                _ => {
                    log::warn!(
                        "Invalid checksum length for {}. Skipping verification.",
                        model_info.name
                    );
                    log::warn!(
                        "Expected SHA1 (40 chars) or SHA256 (64 chars), got {} chars.",
                        model_info.sha256.len()
                    );
                }
            }
        } else {
            log::warn!(
                "No checksum available for {}. Skipping verification.",
                model_info.name
            );
            log::warn!("File integrity cannot be guaranteed without checksum verification.");
        }

        Ok(())
    }

    /// Verify the SHA256 checksum of a downloaded file
    async fn verify_sha256_checksum(
        file_path: &PathBuf,
        expected_checksum: &str,
    ) -> Result<(), String> {
        // Open the file
        let mut file = fs::File::open(file_path)
            .await
            .map_err(|e| format!("Failed to open file for checksum verification: {}", e))?;

        // Read file in chunks and calculate hash
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 8192]; // 8KB buffer

        loop {
            let bytes_read = file
                .read(&mut buffer)
                .await
                .map_err(|e| format!("Failed to read file for checksum: {}", e))?;

            if bytes_read == 0 {
                break;
            }

            hasher.update(&buffer[..bytes_read]);
        }

        // Get the final hash
        let result = hasher.finalize();
        let calculated_checksum = format!("{:x}", result);

        // Compare checksums
        if calculated_checksum != expected_checksum {
            // Delete the corrupted file
            let _ = fs::remove_file(file_path).await;
            return Err(format!(
                "Checksum verification failed!\nExpected: {}\nCalculated: {}\nFile has been deleted.",
                expected_checksum,
                calculated_checksum
            ));
        }

        log::info!("SHA256 checksum verified successfully!");
        Ok(())
    }

    /// Verify the SHA1 checksum of a downloaded file (legacy support for whisper.cpp models)
    async fn verify_sha1_checksum(
        file_path: &PathBuf,
        expected_checksum: &str,
    ) -> Result<(), String> {
        // Open the file
        let mut file = fs::File::open(file_path)
            .await
            .map_err(|e| format!("Failed to open file for checksum verification: {}", e))?;

        // Read file in chunks and calculate hash
        let mut hasher = Sha1::new();
        let mut buffer = vec![0; 8192]; // 8KB buffer

        loop {
            let bytes_read = file
                .read(&mut buffer)
                .await
                .map_err(|e| format!("Failed to read file for checksum: {}", e))?;

            if bytes_read == 0 {
                break;
            }

            hasher.update(&buffer[..bytes_read]);
        }

        // Get the final hash
        let result = hasher.finalize();
        let calculated_checksum = format!("{:x}", result);

        // Compare checksums
        if calculated_checksum != expected_checksum {
            // Delete the corrupted file
            let _ = fs::remove_file(file_path).await;
            return Err(format!(
                "SHA1 checksum verification failed!\nExpected: {}\nCalculated: {}\nFile has been deleted.",
                expected_checksum,
                calculated_checksum
            ));
        }

        log::info!("SHA1 checksum verified successfully!");
        Ok(())
    }
}
