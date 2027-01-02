use super::catalog::{pack, Asset, CATALOG};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager};

static CHANGE: std::sync::Mutex<()> = std::sync::Mutex::new(());
static CANCEL_EPOCH: AtomicU64 = AtomicU64::new(0);
const CHANGE_BUSY: &str = "Another TinyASR change is in progress";
const DOWNLOAD_CANCELLED: &str = "TinyASR download cancelled";

/// Only a change that actually held the lock clears its pending request.
fn clears_pending_on_failure(download: bool, error: &str) -> bool {
    download && error != CHANGE_BUSY
}

pub fn root<R: tauri::Runtime>(app: &AppHandle<R>) -> Result<PathBuf, &'static str> {
    app.path()
        .app_data_dir()
        .map(|p| p.join("models/tinyasr"))
        .map_err(|_| "App storage unavailable")
}
impl Asset {
    pub fn path(&self, dir: &Path) -> PathBuf {
        dir.join(self.file.trim_end_matches(".gz"))
    }
    fn disk(&self, dir: &Path) -> u64 {
        fs::symlink_metadata(self.path(dir))
            .ok()
            .filter(|m| m.is_file())
            .map_or(0, |m| m.len())
    }
}
fn shared() -> [&'static Asset; 2] {
    [&CATALOG.shared.silero_vad, &CATALOG.shared.tinylid]
}
pub fn installed(dir: &Path) -> Vec<&'static Asset> {
    if shared().iter().any(|a| a.disk(dir) == 0) {
        return vec![];
    }
    CATALOG.packs.iter().filter(|p| p.disk(dir) > 0).collect()
}
pub fn ready<R: tauri::Runtime>(app: &AppHandle<R>, language: &str) -> bool {
    root(app).is_ok_and(|dir| {
        installed(&dir)
            .iter()
            .any(|p| language == "auto" || p.languages.iter().any(|l| l == language))
    })
}
pub fn is_downloaded<R: tauri::Runtime>(app: &AppHandle<R>, model: &str) -> Option<bool> {
    if model == "tinyasr" {
        return Some(root(app).is_ok_and(|dir| !installed(&dir).is_empty()));
    }
    pack(model)
        .ok()
        .map(|_| root(app).is_ok_and(|dir| installed(&dir).iter().any(|p| p.id == model)))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    id: &'static str,
    languages: &'static [String],
    download_bytes: u64,
    disk_bytes: u64,
    installed: bool,
}
#[tauri::command]
pub fn tinyasr_packs(app: AppHandle) -> Result<Vec<Status>, String> {
    let dir = root(&app)?;
    let extra: u64 = shared()
        .iter()
        .filter(|a| a.disk(&dir) == 0)
        .map(|a| a.size)
        .sum();
    Ok(CATALOG
        .packs
        .iter()
        .map(|p| {
            let disk_bytes = p.disk(&dir);
            Status {
                id: &p.id,
                languages: &p.languages,
                download_bytes: extra + if disk_bytes == 0 { p.size } else { 0 },
                disk_bytes,
                installed: extra == 0 && disk_bytes > 0,
            }
        })
        .collect())
}

pub(super) fn publish(dir: &Path, asset: &Asset, bytes: &[u8]) -> Result<(), &'static str> {
    if bytes.len() as u64 != asset.size || format!("{:x}", Sha256::digest(bytes)) != asset.sha256 {
        return Err("TinyASR download failed verification");
    }
    let mut temp =
        tempfile::NamedTempFile::new_in(dir).map_err(|_| "Cannot create TinyASR temporary file")?;
    std::io::copy(&mut flate2::read::GzDecoder::new(bytes), &mut temp)
        .map_err(|_| "Cannot unpack TinyASR download")?;
    temp.flush().map_err(|_| "Cannot write TinyASR download")?;
    temp.persist(asset.path(dir))
        .map_err(|_| "Cannot install TinyASR download")?;
    Ok(())
}
fn install(
    dir: &Path,
    p: &Asset,
    epoch: u64,
    progress: impl Fn(u64, u64),
) -> Result<(), &'static str> {
    fs::create_dir_all(dir).map_err(|_| "Cannot create TinyASR directory")?;
    let pending: Vec<_> = shared()
        .into_iter()
        .chain([p])
        .filter(|a| a.disk(dir) == 0)
        .collect();
    let total = pending.iter().map(|a| a.size).sum();
    let mut done = 0;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(600))
        .no_gzip()
        .build()
        .map_err(|_| "Cannot start TinyASR download")?;
    for asset in pending {
        use std::io::Read;
        let mut response = client
            .get(&asset.url)
            .send()
            .and_then(|r| r.error_for_status())
            .map_err(|_| "Cannot download TinyASR pack")?
            .take(asset.size + 1);
        let mut bytes = Vec::with_capacity(asset.size as usize);
        let mut buf = vec![0; 128 * 1024];
        let mut last = 0;
        loop {
            if CANCEL_EPOCH.load(Ordering::Relaxed) != epoch {
                return Err(DOWNLOAD_CANCELLED);
            }
            let n = response
                .read(&mut buf)
                .map_err(|_| "TinyASR download interrupted")?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
            done += n as u64;
            if done - last >= 256 * 1024 {
                progress(done, total);
                last = done;
            }
        }
        publish(dir, asset, &bytes)?;
    }
    Ok(())
}
fn remove(dir: &Path, p: &Asset) -> Result<(), &'static str> {
    let mut engine = super::engine::lock();
    engine.unload();
    let delete = |asset: &Asset| match fs::remove_file(asset.path(dir)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("Cannot remove TinyASR files"),
    };
    delete(p)?;
    if !CATALOG.packs.iter().any(|a| a.disk(dir) > 0) {
        for a in shared() {
            delete(a)?;
        }
    }
    Ok(())
}
#[tauri::command]
pub fn cancel_tinyasr_download() {
    CANCEL_EPOCH.fetch_add(1, Ordering::Relaxed);
}

#[tauri::command]
pub async fn change_tinyasr_pack(app: AppHandle, id: String, download: bool) -> Result<(), String> {
    let p = pack(&id)?;
    let dir = root(&app)?;
    let handle = app.clone();
    let pack_id = id.clone();
    let epoch = CANCEL_EPOCH.load(Ordering::Relaxed);
    let outcome = tauri::async_runtime::spawn_blocking(move || -> Result<(), &'static str> {
        let _guard = CHANGE.try_lock().map_err(|_| CHANGE_BUSY)?;
        if download {
            install(&dir, p, epoch, |done, total| {
                let pct = 100 * done / total.max(1);
                let _ = handle.emit(
                    "tinyasr-progress",
                    serde_json::json!({"id": &pack_id, "percent": pct}),
                );
                crate::commands::engine_switch::download_progress(&handle, &pack_id, pct as f64);
            })
        } else {
            remove(&dir, p)
        }
    })
    .await
    .unwrap_or(Err("TinyASR operation failed"));

    if let Err(err) = outcome {
        if clears_pending_on_failure(download, err) {
            crate::commands::engine_switch::download_stopped(&app, &id);
        }
        return Err(err.to_string());
    }

    if download {
        crate::commands::engine_switch::model_downloaded(&app, &id).await;
    }
    crate::menu::runtime::refresh(&app);
    crate::recognition::emit_recognition_availability(&app).await;
    Ok(())
}

pub fn model_info(app: &AppHandle) -> crate::commands::model::UnifiedModelInfo {
    let (packs, size) = root(app)
        .map(|dir| {
            let packs = installed(&dir);
            let size = packs
                .iter()
                .copied()
                .chain(shared())
                .map(|p| p.disk(&dir))
                .sum();
            (packs, size)
        })
        .unwrap_or_default();
    let mut languages: Vec<_> = packs
        .iter()
        .flat_map(|p| p.languages.iter().cloned())
        .collect();
    if !packs.is_empty() {
        languages.push("auto".into());
    }
    languages.sort_unstable();
    languages.dedup();
    crate::commands::model::UnifiedModelInfo {
        name: "tinyasr".into(),
        display_name: "TinyASR".into(),
        engine: "tinyasr".into(),
        kind: "local".into(),
        size,
        downloaded: !packs.is_empty(),
        recommended: false,
        requires_setup: false,
        url: String::new(),
        sha256: String::new(),
        speed_score: 0,
        accuracy_score: 0,
        available_models: None,
        underlying_model: None,
        supported_languages: Some(languages),
        runtime: Some("cpu".into()),
        gpu_controls_available: false,
        update_size: None,
        lifecycle: crate::model_lifecycle::ModelLifecycle::Active,
        successor: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tampering_fails_before_decompression_or_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let mut gz = flate2::write::GzEncoder::new(vec![], Default::default());
        gz.write_all(b"verified").unwrap();
        let mut bytes = gz.finish().unwrap();
        let a = Asset {
            file: "test.gz".into(),
            sha256: format!("{:x}", Sha256::digest(&bytes)),
            size: bytes.len() as u64,
            id: String::new(),
            languages: vec![],
            url: String::new(),
        };
        publish(dir.path(), &a, &bytes).unwrap();
        bytes[0] ^= 1;
        assert_eq!(
            publish(dir.path(), &a, &bytes),
            Err("TinyASR download failed verification")
        );
        assert_eq!(fs::read(a.path(dir.path())).unwrap(), b"verified");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
    #[test]
    fn lock_contention_does_not_clear_the_pending_language() {
        assert!(
            !clears_pending_on_failure(true, CHANGE_BUSY),
            "a contended change must leave PendingLanguage intact"
        );
        assert!(
            clears_pending_on_failure(true, DOWNLOAD_CANCELLED),
            "the lock holder clears PendingLanguage on cancel"
        );
        assert!(clears_pending_on_failure(
            true,
            "Cannot download TinyASR pack"
        ));
        assert!(!clears_pending_on_failure(
            false,
            "Cannot remove TinyASR files"
        ));
    }

    #[test]
    fn shared_files_survive_until_last_pack_removed() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let bn = pack("bn").unwrap();
        let ja = pack("ja").unwrap();
        for a in shared().into_iter().chain([bn, ja]) {
            fs::write(a.path(dir), b"data").unwrap();
        }
        remove(dir, bn).unwrap();
        assert_eq!(installed(dir)[0].id, "ja");
        remove(dir, ja).unwrap();
        assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    }
}
