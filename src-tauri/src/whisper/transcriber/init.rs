use std::path::Path;
use std::time::Instant;

use whisper_rs::{WhisperContext, WhisperContextParameters};

use crate::utils::logger::*;

use super::backend::record_attempt_backend;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use super::eager_native;
use super::Transcriber;

impl Transcriber {
    /// Acceleration label this loaded instance serves (plan 060.1).
    pub(crate) fn backend(&self) -> &'static str {
        self.backend
    }

    pub fn new(model_path: &Path, speed_mode: bool) -> Result<Self, String> {
        crate::whisper::ensure_cpu_supported()?;
        let init_start = Instant::now();
        let model_path_str = model_path
            .to_str()
            .ok_or_else(|| format!("Model path contains invalid UTF-8: {:?}", model_path))?;

        log_start("TRANSCRIBER_INIT");
        log_with_context(
            log::Level::Debug,
            "Initializing transcriber",
            &[
                ("model_path", model_path_str),
                ("platform", std::env::consts::OS),
            ],
        );

        #[cfg(not(target_os = "macos"))]
        let _ = speed_mode;

        // Log model file info
        if let Ok(metadata) = std::fs::metadata(model_path) {
            let size_mb = metadata.len() / 1024 / 1024;
            log_file_operation(
                "MODEL_LOAD",
                model_path_str,
                true,
                Some(metadata.len()),
                None,
            );
            log::info!("🤖 Model file size: {}MB", size_mb);
        }

        // Configure GPU usage based on platform and features
        let mut ctx_params = WhisperContextParameters::default();

        // macOS: Try Metal first, fallback to CPU if it fails
        // Note: Metal GPU acceleration only works on Apple Silicon (aarch64), not Intel Macs
        #[cfg(target_os = "macos")]
        {
            let is_apple_silicon = std::env::consts::ARCH == "aarch64";

            if !is_apple_silicon {
                log_with_context(
                    log::Level::Info,
                    "🎮 METAL_SKIP",
                    &[
                        ("reason", "Intel Mac detected"),
                        ("arch", std::env::consts::ARCH),
                        ("fallback_to", "CPU"),
                    ],
                );
                log::info!("⚠️ Intel Mac detected - using CPU-only mode (Metal GPU not supported)");
                ctx_params.use_gpu(false);
            } else {
                ctx_params.use_gpu(true);
                if speed_mode {
                    ctx_params.flash_attn(true);
                    log::info!("[PERFORMANCE] Whisper speed mode enabled (Metal flash attention)");
                }
            }

            let metal_start = Instant::now();

            log_with_context(
                log::Level::Info,
                "🎮 METAL_INIT",
                &[
                    ("backend", if is_apple_silicon { "Metal" } else { "CPU" }),
                    ("platform", "macOS"),
                    ("arch", std::env::consts::ARCH),
                    (
                        "attempt",
                        if is_apple_silicon {
                            "gpu_first"
                        } else {
                            "cpu_only"
                        },
                    ),
                ],
            );

            // Retain the selected attempt even when context initialization fails.
            record_attempt_backend(if is_apple_silicon { "metal" } else { "cpu" });
            match WhisperContext::new_with_params(model_path_str, ctx_params) {
                Ok(ctx) => {
                    let cpu_profile = !is_apple_silicon;
                    let init_time = metal_start.elapsed().as_millis();
                    let backend_type = if cpu_profile { "CPU" } else { "Metal GPU" };
                    let acceleration = if cpu_profile { "disabled" } else { "enabled" };

                    log_performance(
                        "METAL_INIT",
                        init_time as u64,
                        Some(if cpu_profile {
                            "cpu_only"
                        } else {
                            "gpu_acceleration_enabled"
                        }),
                    );
                    log_with_context(
                        log::Level::Info,
                        if cpu_profile {
                            "🎮 CPU_INIT"
                        } else {
                            "🎮 METAL_SUCCESS"
                        },
                        &[
                            ("init_time_ms", init_time.to_string().as_str()),
                            ("acceleration", acceleration),
                        ],
                    );

                    log_complete("TRANSCRIBER_INIT", init_start.elapsed().as_millis() as u64);
                    log_with_context(
                        log::Level::Debug,
                        "Transcriber initialized",
                        &[("backend", backend_type), ("model_path", model_path_str)],
                    );

                    let backend = if cpu_profile { "cpu" } else { "metal" };
                    return Ok(Self {
                        reusable_state: std::sync::Mutex::new(None),
                        context: ctx,
                        cpu_profile,
                        backend,
                        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                        eager_model: eager_native::ModelLease::default(),
                    });
                }
                Err(gpu_err) => {
                    log_with_context(
                        log::Level::Info,
                        "🎮 METAL_FALLBACK",
                        &[
                            ("error", gpu_err.to_string().as_str()),
                            ("fallback_to", "CPU"),
                            (
                                "attempt_time_ms",
                                metal_start.elapsed().as_millis().to_string().as_str(),
                            ),
                        ],
                    );

                    ctx_params = WhisperContextParameters::default();
                    ctx_params.use_gpu(false);
                    log::info!("🔄 Attempting CPU-only initialization...");
                }
            }
        }

        // Windows: CPU-only in main binary. GPU runs in whisper-vulkan-sidecar process.
        #[cfg(target_os = "windows")]
        {
            log::info!("Windows: Using CPU-only Whisper path (GPU via sidecar)");
            ctx_params.use_gpu(false);
        }

        // Create context (for Windows CPU fallback or other platforms)
        let cpu_start = Instant::now();
        record_attempt_backend("cpu");
        let ctx = WhisperContext::new_with_params(model_path_str, ctx_params).map_err(|e| {
            log_failed("TRANSCRIBER_INIT", &e.to_string());
            log_with_context(
                log::Level::Debug,
                "CPU fallback failed",
                &[("model_path", model_path_str), ("backend", "CPU_FALLBACK")],
            );
            format!("Failed to load model: {}", e)
        })?;

        let backend_type = "CPU";

        let cpu_time = cpu_start.elapsed().as_millis();

        log_with_context(
            log::Level::Info,
            "🎮 WHISPER_BACKEND",
            &[
                ("backend", backend_type),
                ("gpu_used", "false"),
                ("init_time_ms", cpu_time.to_string().as_str()),
            ],
        );

        log_complete("TRANSCRIBER_INIT", init_start.elapsed().as_millis() as u64);
        log_with_context(
            log::Level::Debug,
            "Transcriber initialization complete",
            &[
                ("backend", backend_type),
                ("model_path", model_path_str),
                ("gpu_acceleration", "false"),
            ],
        );

        log::info!(
            "✅ Whisper initialized successfully using {} backend",
            backend_type
        );

        // Log model capabilities and validation
        log_with_context(
            log::Level::Debug,
            "Model initialization validation",
            &[
                ("model_loaded", "true"),
                ("backend", backend_type),
                ("supports_multilingual", "true"), // Whisper models are multilingual
                (
                    "model_size_mb",
                    (std::fs::metadata(model_path)
                        .map(|m| m.len() / 1024 / 1024)
                        .unwrap_or(0)
                        .to_string())
                    .as_str(),
                ),
            ],
        );

        Ok(Self {
            reusable_state: std::sync::Mutex::new(None),
            context: ctx,
            cpu_profile: true,
            backend: "cpu",
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            eager_model: eager_native::ModelLease::default(),
        })
    }
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
impl Transcriber {
    pub(crate) fn cpu_for_test(model_path: &Path) -> Self {
        let mut params = WhisperContextParameters::default();
        params.use_gpu(false);
        Self {
            reusable_state: std::sync::Mutex::new(None),
            context: WhisperContext::new_with_params(model_path, params)
                .expect("CPU Whisper model"),
            cpu_profile: true,
            backend: "cpu",
            eager_model: eager_native::ModelLease::default(),
        }
    }
}
