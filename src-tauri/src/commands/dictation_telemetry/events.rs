/// A take whose capture is being handed to the kept-take store.
pub(crate) fn kept(generation: u64, kind: crate::recording::island::RecoveryKind) {
    if let Ok(kind) = serde_json::to_value(kind) {
        crate::observability::update(generation, "recovery_kind", kind);
    }
}

pub(crate) fn kept_storage_failed(generation: u64) {
    crate::observability::update(generation, "kept_storage_failed", true.into());
}

/// The live preview stream to the engine failed while the take was recording.
pub(crate) fn preview_stream_failed(generation: u64) {
    crate::observability::update(generation, "preview_stream_failed", true.into());
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn paste_blocked(generation: u64, block: crate::insertion::menu_tracking::PasteBlock) {
    crate::observability::update(generation, "paste_block", block.as_str().into());
}

#[cfg(any(test, not(all(target_os = "windows", target_arch = "x86_64"))))]
pub(crate) fn engine_reload(generation: u64, reload: crate::parakeet::keep_warm::TakeReload) {
    crate::observability::update(generation, "engine_reload", reload.as_str().into());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EngineFallback {
    Model,
    /// Whisper's Vulkan sidecar failed and the take re-ran on the CPU. That
    /// path is Windows-only, so the variant has no producer elsewhere.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    GpuToCpu,
}

pub(crate) fn engine_fallback(generation: u64, fallback: EngineFallback) {
    let value = match fallback {
        EngineFallback::Model => "model",
        EngineFallback::GpuToCpu => "gpu_to_cpu",
    };
    crate::observability::update(generation, "engine_fallback", value.into());
}

/// Free space on the capture volume and memory headroom, sampled off the start
/// path as closed buckets. A take that ends first reports `unknown`.
pub(crate) fn sample_take_resources(generation: u64, capture_dir: Option<std::path::PathBuf>) {
    if crate::observability::take_epoch(generation).is_none() {
        return;
    }
    tauri::async_runtime::spawn_blocking(move || {
        let free = capture_dir
            .and_then(|dir| crate::parakeet::download::available_space(&dir, "capture").ok());
        crate::observability::update(generation, "disk_free", disk_free_bucket(free).into());
        let mut system = sysinfo::System::new();
        system.refresh_memory();
        crate::observability::update(
            generation,
            "memory_pressure",
            memory_pressure_bucket(system.available_memory(), system.total_memory()).into(),
        );
    });
}

pub(crate) fn disk_free_bucket(bytes: Option<u64>) -> &'static str {
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * MB;
    match bytes {
        None => "unknown",
        Some(b) if b < 256 * MB => "lt_256mb",
        Some(b) if b < GB => "256mb_1gb",
        Some(b) if b < 5 * GB => "1_5gb",
        Some(b) if b < 20 * GB => "5_20gb",
        Some(_) => "gte_20gb",
    }
}

/// Available share of physical memory: >= 20 % normal, 10-20 % elevated,
/// 5-10 % high, below 5 % critical.
pub(crate) fn memory_pressure_bucket(available: u64, total: u64) -> &'static str {
    if total == 0 {
        return "unknown";
    }
    let percent = u128::from(available.min(total)) * 100 / u128::from(total);
    match percent {
        20.. => "normal",
        10..=19 => "elevated",
        5..=9 => "high",
        _ => "critical",
    }
}
