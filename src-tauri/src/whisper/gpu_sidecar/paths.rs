#![cfg_attr(not(target_os = "windows"), allow(dead_code, unused_imports))]

use std::path::{Path, PathBuf};

use tauri::{AppHandle, Manager};

#[cfg(target_os = "windows")]
const SIDECAR_CANDIDATES: &[&str] = &[
    "whisper-vulkan-sidecar.exe",
    "whisper-vulkan-sidecar-x86_64-pc-windows-msvc.exe",
];

#[cfg(not(target_os = "windows"))]
const SIDECAR_CANDIDATES: &[&str] = &["whisper-vulkan-sidecar"];

pub(super) fn resolve_sidecar_binary(app: &AppHandle) -> Result<PathBuf, String> {
    let search_dirs = sidecar_search_dirs(
        app.path().resource_dir().ok(),
        std::env::current_exe().ok(),
        dev_sidecar_cwd(),
    );
    for dir in &search_dirs {
        for name in SIDECAR_CANDIDATES {
            let candidate = dir.join(name);
            if candidate.exists() {
                return Ok(candidate);
            }
        }
    }

    Err(format!(
        "Whisper Vulkan sidecar not found in {} locations",
        search_dirs.len() * SIDECAR_CANDIDATES.len()
    ))
}

pub(super) fn sidecar_search_dirs(
    resource_dir: Option<PathBuf>,
    exe_path: Option<PathBuf>,
    dev_cwd: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    if let Some(resource_dir) = resource_dir {
        push_sidecar_dir(&mut dirs, resource_dir);
    }

    if let Some(exe_dir) = exe_path.and_then(|path| path.parent().map(Path::to_path_buf)) {
        push_unique_dir(&mut dirs, exe_dir);
    }

    if let Some(cwd) = dev_cwd {
        push_sidecar_dir(&mut dirs, cwd.clone());
        push_sidecar_dir(&mut dirs, cwd.join(".."));
    }

    dirs
}

fn push_sidecar_dir(dirs: &mut Vec<PathBuf>, base: PathBuf) {
    push_unique_dir(dirs, base.clone());
    push_unique_dir(
        dirs,
        base.join("sidecar").join("whisper-vulkan").join("dist"),
    );
}

fn push_unique_dir(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dirs.iter().any(|existing| existing == &dir) {
        dirs.push(dir);
    }
}

#[cfg(debug_assertions)]
fn dev_sidecar_cwd() -> Option<PathBuf> {
    std::env::current_dir().ok()
}

#[cfg(not(debug_assertions))]
fn dev_sidecar_cwd() -> Option<PathBuf> {
    None
}
