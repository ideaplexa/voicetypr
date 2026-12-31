#![cfg_attr(not(target_os = "windows"), allow(dead_code, unused_imports))]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GpuDiagnostic {
    pub(super) code: &'static str,
    pub(super) action: &'static str,
    pub(super) message: &'static str,
}

pub(crate) fn is_permanent_gpu_refusal_code(code: &str) -> bool {
    matches!(
        code,
        "no_suitable_gpu" | "gpu_unsuitable" | "cpu_isa_unsupported"
    )
}

pub(super) fn classify_gpu_error(error: &str) -> GpuDiagnostic {
    let normalized = error.to_ascii_lowercase();
    let mentions_vulkan = normalized.contains("vulkan")
        || normalized.contains("vkcreateinstance")
        || normalized.contains("context_failed")
        || normalized.contains("probe_failed");

    if normalized.contains("cpu_isa_unsupported")
        || normalized.contains("avx2/fma/f16c")
        || normalized.contains("lacks required avx2")
    {
        return GpuDiagnostic {
            code: "cpu_isa_unsupported",
            action: "switch_engine",
            message: "This CPU lacks AVX2/FMA/F16C instructions required for Whisper. Switch to Parakeet, TinyASR, or a cloud engine instead.",
        };
    }

    if normalized.contains("gpu_unsuitable")
        || normalized.contains("too slow or unsuitable")
        || normalized.contains("warm encode")
    {
        return GpuDiagnostic {
            code: "gpu_unsuitable",
            action: "gpu_refused",
            message: "This GPU isn't suitable for local Vulkan acceleration. Voicetypr will stay on CPU mode for this session.",
        };
    }

    if normalized.contains("no_suitable_gpu")
        || normalized.contains("no suitable gpu")
        || normalized.contains("no suitable vulkan gpu")
    {
        return GpuDiagnostic {
            code: "no_suitable_gpu",
            action: "gpu_refused",
            message: "No compatible discrete or integrated Vulkan GPU was found. Voicetypr will stay on CPU mode for this session.",
        };
    }

    if normalized.contains("select or download")
        || normalized.contains("download a local whisper model")
        || normalized.contains("model path contains invalid")
    {
        return GpuDiagnostic {
            code: "model_missing",
            action: "download_model",
            message: "Select or download a local Whisper model before testing GPU acceleration.",
        };
    }

    if normalized.contains("vulkan loader missing")
        || (normalized.contains("vulkan-1.dll") && normalized.contains("missing"))
    {
        return GpuDiagnostic {
            code: "vulkan_loader_missing",
            action: "update_graphics_driver",
            message: "Vulkan is not installed. Install or update your NVIDIA, AMD, or Intel graphics driver, then try GPU acceleration again.",
        };
    }

    if normalized.contains("whisper vulkan sidecar not found")
        || normalized.contains("sidecar was not started")
        || normalized.contains("stdin was not captured")
        || normalized.contains("stdout was not captured")
    {
        return GpuDiagnostic {
            code: "sidecar_missing",
            action: "report_bug",
            message: "GPU acceleration is missing or damaged. Reinstall Voicetypr, then report a bug if this continues.",
        };
    }

    if normalized.contains("failed to parse")
        || normalized.contains("response id mismatch")
        || normalized.contains("unexpected vulkan")
        || normalized.contains("failed to encode")
    {
        return GpuDiagnostic {
            code: "sidecar_protocol_error",
            action: "report_bug",
            message: "GPU acceleration returned an unexpected response. Voicetypr is using CPU mode; please report this bug.",
        };
    }

    if normalized.contains("timed out") {
        return GpuDiagnostic {
            code: "sidecar_timeout",
            action: "use_cpu",
            message: "Graphics acceleration didn’t respond in time. Voicetypr is using CPU mode.",
        };
    }

    if normalized.contains("no vulkan device")
        || normalized.contains("no suitable vulkan device")
        || (mentions_vulkan && normalized.contains("device init"))
    {
        return GpuDiagnostic {
            code: "vulkan_device_missing",
            action: "update_graphics_driver",
            message: "No compatible Vulkan GPU was found. Install or update your NVIDIA, AMD, or Intel graphics driver, then try GPU acceleration again.",
        };
    }

    if normalized.contains("vkcreateinstance")
        || normalized.contains("context_failed")
        || normalized.contains("probe_failed")
        || (mentions_vulkan
            && (normalized.contains("loader")
                || normalized.contains("vulkan-1")
                || normalized.contains("backend init")
                || normalized.contains("failed to spawn")
                || normalized.contains("failed to read")
                || normalized.contains("failed to write")
                || normalized.contains("failed to flush")
                || normalized.contains("exited before responding")))
    {
        return GpuDiagnostic {
            code: "driver_or_runtime_failed",
            action: "update_graphics_driver",
            message: "Vulkan GPU acceleration failed to start. Install or update your NVIDIA, AMD, or Intel graphics driver. Voicetypr is using CPU mode.",
        };
    }

    GpuDiagnostic {
        code: "gpu_failed",
        action: "use_cpu",
        message: "GPU acceleration failed. Voicetypr is using CPU mode. Retry GPU after updating your graphics driver, or report this with logs if it continues.",
    }
}
