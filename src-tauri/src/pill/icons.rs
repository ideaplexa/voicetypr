//! Opaque app identity keys. Paths remain exclusively in this in-memory registry.
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Mutex, time::SystemTime};
use tauri::{Manager, WebviewWindow};
#[derive(Default)]
pub struct IconCache(Mutex<HashMap<String, IconEntry>>);
struct IconEntry {
    path: String,
    modified: Option<SystemTime>,
    image: Option<String>,
}

pub fn register(app: &tauri::AppHandle, path: &std::path::Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    #[cfg(target_os = "macos")]
    let path = path
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")))?;
    let path = path.to_str()?.to_owned();
    #[cfg(target_os = "macos")]
    let identity =
        objc2_foundation::NSBundle::bundleWithPath(&objc2_foundation::NSString::from_str(&path))?
            .bundleIdentifier()?
            .to_string();
    #[cfg(not(target_os = "macos"))]
    let identity = &path;
    let key = hex::encode(Sha256::digest(identity.as_bytes()));
    let cache = app.state::<IconCache>();
    let mut entries = cache.0.lock().unwrap();
    // Bound memory when many different apps are used; failure falls back to a tile.
    if entries.len() >= 256 && !entries.contains_key(&key) {
        entries.clear();
    }
    let entry = entries.entry(key.clone()).or_insert_with(|| IconEntry {
        path: path.clone(),
        modified: None,
        image: None,
    });
    entry.update_path(path);
    Some(key)
}
impl IconEntry {
    fn update_path(&mut self, path: String) {
        if self.path != path {
            self.path = path;
            self.modified = None;
            self.image = None;
        }
    }
    fn update_modified(&mut self, modified: Option<SystemTime>) {
        if self.modified != modified {
            self.modified = modified;
            self.image = None;
        }
    }
    fn cache_image(&mut self, path: &str, modified: Option<SystemTime>, image: Option<String>) {
        if self.path == path && self.modified == modified {
            self.image = image;
        }
    }
}

#[tauri::command]
pub async fn pill_app_icon(window: WebviewWindow, icon_key: String) -> Option<String> {
    if !matches!(window.label(), "pill" | "main") {
        return None;
    }
    let app = window.app_handle().clone();
    let path = {
        let cache = app.state::<IconCache>();
        let entries = cache.0.lock().unwrap();
        let entry = entries.get(&icon_key)?;
        entry.path.clone()
    };
    let lookup_path = path.clone();
    let modified = tauri::async_runtime::spawn_blocking(move || {
        std::fs::metadata(lookup_path)
            .and_then(|m| m.modified())
            .ok()
    })
    .await
    .ok()
    .flatten();
    {
        let cache = app.state::<IconCache>();
        let mut entries = cache.0.lock().unwrap();
        let entry = entries.get_mut(&icon_key)?;
        if entry.path != path {
            return None;
        }
        entry.update_modified(modified);
        if let Some(image) = &entry.image {
            return Some(image.clone());
        }
    }
    #[cfg(target_os = "macos")]
    let image = crate::commands::utils::get_application_icon(app.clone(), path.clone())
        .await
        .ok()
        .flatten();
    #[cfg(target_os = "windows")]
    let lookup_path = path.clone();
    #[cfg(target_os = "windows")]
    let image = tauri::async_runtime::spawn_blocking(move || windows_icon(&lookup_path))
        .await
        .ok()
        .flatten();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let image = {
        let _ = &path;
        None
    };
    if let Some(entry) = app
        .state::<IconCache>()
        .0
        .lock()
        .unwrap()
        .get_mut(&icon_key)
    {
        entry.cache_image(&path, modified, image.clone());
    }
    image
}

/// Only local drive-letter paths may reach the shell; reject UNC,
/// verbatim, device and rooted paths so the shell never resolves a remote share.
pub(crate) fn is_local_windows_icon_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with(r"\\") || path.starts_with("//") {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        use std::path::{Component, Prefix};
        matches!(
            std::path::Path::new(path).components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}

/// Metadata of an executable the shell may open: a local drive path with no
/// `..`, naming a file that is not a symlink. Packaged app reparse points that
/// are not links to another location are files and pass.
pub(crate) fn local_icon_file(path: &str) -> Option<std::fs::Metadata> {
    let file = std::path::Path::new(path);
    if !is_local_windows_icon_path(path)
        || file
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return None;
    }
    let metadata = std::fs::symlink_metadata(file).ok()?;
    (!metadata.file_type().is_symlink() && metadata.is_file()).then_some(metadata)
}

#[cfg(target_os = "windows")]
pub(crate) use windows_shell::windows_icon;

#[cfg(target_os = "windows")]
#[path = "icons_windows.rs"]
mod windows_shell;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_lookup_can_retry_and_reregistered_path_invalidates_image() {
        let mut entry = IconEntry {
            path: "/old".into(),
            modified: None,
            image: None,
        };
        entry.cache_image("/old", None, None);
        assert!(entry.image.is_none());
        entry.cache_image("/old", None, Some("image".into()));
        assert_eq!(entry.image.as_deref(), Some("image"));
        entry.update_path("/new".into());
        assert_eq!(entry.path, "/new");
        assert!(entry.image.is_none());
        entry.cache_image("/old", None, Some("stale".into()));
        assert!(entry.image.is_none());
    }

    #[test]
    fn icon_lookup_accepts_only_plain_local_files() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("app.exe");
        std::fs::write(&exe, b"x").unwrap();
        let accepts = |path: &std::path::Path| local_icon_file(path.to_str().unwrap()).is_some();
        assert!(accepts(&exe));
        assert!(!accepts(dir.path()));
        assert!(!accepts(&dir.path().join("missing.exe")));
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        assert!(!accepts(&dir.path().join("sub/../app.exe")));
        assert!(local_icon_file(r"\\server\share\app.exe").is_none());
        #[cfg(unix)]
        {
            let link = dir.path().join("link.exe");
            std::os::unix::fs::symlink(&exe, &link).unwrap();
            assert!(!accepts(&link));
        }
    }

    #[test]
    fn modified_application_invalidates_image_and_rejects_stale_encoding() {
        let mut entry = IconEntry {
            path: "/app".into(),
            modified: None,
            image: Some("old".into()),
        };
        let updated = Some(SystemTime::now());
        entry.update_modified(updated);
        assert!(entry.image.is_none());
        entry.cache_image("/app", None, Some("stale".into()));
        assert!(entry.image.is_none());
        entry.cache_image("/app", updated, Some("current".into()));
        entry.update_modified(updated);
        assert_eq!(entry.image.as_deref(), Some("current"));
    }
}
