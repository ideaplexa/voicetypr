// This module provides comprehensive system monitoring capabilities for diagnostics
// It's intentionally preserved for debugging and future performance monitoring
#![allow(dead_code)]

use once_cell::sync::Lazy;
use std::path::Path;
use std::sync::Mutex;
use sysinfo::{Disks, System};

/// System resource thresholds (configurable via environment variables)
mod thresholds {
    /// CPU usage warning threshold (default: 80%)
    pub fn cpu_warning_percent() -> f32 {
        std::env::var("VOICETYPR_CPU_THRESHOLD")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(80.0)
    }

    /// Memory usage warning threshold (default: 85%)
    pub fn memory_warning_percent() -> u64 {
        std::env::var("VOICETYPR_MEMORY_THRESHOLD")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(85)
    }

    /// Disk space critical threshold in GB (default: 1.0 GB)
    pub fn disk_critical_gb() -> f64 {
        std::env::var("VOICETYPR_DISK_THRESHOLD")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1.0)
    }
}

/// Global system instance (thread-safe singleton)
static SYSTEM: Lazy<Mutex<System>> = Lazy::new(|| {
    let mut system = System::new_all();
    system.refresh_all();
    Mutex::new(system)
});

/// Simple struct for system resources
struct SystemResources {
    cpu_usage: f32,
    memory_usage_mb: u64,
    disk_available_gb: f64,
}

/// Get current system resources
fn get_current_resources() -> SystemResources {
    let mut system = match SYSTEM.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            log::error!("System monitor lock poisoned, recovering");
            poisoned.into_inner()
        }
    };
    system.refresh_all();

    let cpu_usage = system.global_cpu_usage();
    let memory_used = system.used_memory();
    let _memory_total = system.total_memory();
    let memory_usage_mb = memory_used / 1_048_576; // Convert to MB

    // Get actual disk space for the current working directory
    let disk_available_gb = get_available_disk_space();

    SystemResources {
        cpu_usage,
        memory_usage_mb,
        disk_available_gb,
    }
}

/// Get available disk space in GB for the current working directory
fn get_available_disk_space() -> f64 {
    // Try to get disk space for the current directory
    let current_dir = std::env::current_dir().unwrap_or_else(|_| Path::new("/").to_path_buf());

    // Create a new Disks instance and refresh it
    let disks = Disks::new_with_refreshed_list();

    // Find the disk that contains our current directory
    for disk in disks.list() {
        // Check if current directory is on this disk
        if current_dir.starts_with(disk.mount_point()) {
            let available_bytes = disk.available_space();
            let available_gb = available_bytes as f64 / 1_073_741_824.0; // Convert bytes to GB

            log::debug!(
                "Disk space check - Mount: {:?}, Available: {:.2}GB",
                disk.mount_point(),
                available_gb
            );

            return available_gb;
        }
    }

    // Fallback: If we can't find the specific disk, return the total available space
    // across all non-removable disks
    let total_available: u64 = disks
        .list()
        .iter()
        .filter(|disk| !disk.is_removable())
        .map(|disk| disk.available_space())
        .sum();

    let available_gb = total_available as f64 / 1_073_741_824.0;

    log::warn!(
        "Could not find specific disk for {:?}, using total available: {:.2}GB",
        current_dir,
        available_gb
    );

    available_gb
}

/// Log system resources before intensive operations (stateless)
pub fn log_resources_before_operation(operation: &str) {
    let resources = get_current_resources();

    log::info!(
        "💻 {}_BEFORE | CPU: {:.1}% | Memory: {}MB | Disk: {:.1}GB",
        operation,
        resources.cpu_usage,
        resources.memory_usage_mb,
        resources.disk_available_gb
    );

    // Warn if resources are constrained (using configurable thresholds)
    if resources.cpu_usage > thresholds::cpu_warning_percent() {
        log::warn!(
            "⚠️ HIGH_CPU_USAGE: {:.1}% (threshold: {:.0}%) - May affect performance",
            resources.cpu_usage,
            thresholds::cpu_warning_percent()
        );
    }

    let total_memory_mb = match SYSTEM.lock() {
        Ok(system) => system.total_memory() / 1_048_576,
        Err(poisoned) => {
            log::error!("System monitor lock poisoned during memory check");
            poisoned.into_inner().total_memory() / 1_048_576
        }
    };

    let memory_threshold = thresholds::memory_warning_percent();
    if resources.memory_usage_mb > total_memory_mb * memory_threshold / 100 {
        log::warn!(
            "⚠️ HIGH_MEMORY_USAGE: {}MB of {}MB (>{:.0}%) - May cause issues",
            resources.memory_usage_mb,
            total_memory_mb,
            memory_threshold
        );
    }

    if resources.disk_available_gb < thresholds::disk_critical_gb() {
        log::error!(
            "❌ LOW_DISK_SPACE: {:.2}GB (threshold: {:.1}GB) - Recording may fail",
            resources.disk_available_gb,
            thresholds::disk_critical_gb()
        );
    }
}

/// Log resource changes after operation (stateless)
pub fn log_resources_after_operation(operation: &str, duration_ms: u64) {
    let resources = get_current_resources();

    log::info!(
        "💻 {}_AFTER | CPU: {:.1}% | Memory: {}MB | Disk: {:.1}GB",
        operation,
        resources.cpu_usage,
        resources.memory_usage_mb,
        resources.disk_available_gb
    );

    log::info!("⏱️ Operation completed in {}ms", duration_ms);
}
