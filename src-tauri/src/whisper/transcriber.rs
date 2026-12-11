use std::path::Path;

tokio::task_local! {
    /// Backend selected for this transcription attempt, recorded before initialization.
    /// A failed initialization retains its attempted backend; unrelated tasks cannot
    /// overwrite it. Reads outside the recording's scope return `None`.
    pub(crate) static ATTEMPT_BACKEND: std::cell::Cell<Option<&'static str>>;
}

pub(crate) fn record_attempt_backend(backend: &'static str) {
    let _ = ATTEMPT_BACKEND.try_with(|slot| slot.set(Some(backend)));
}

pub(crate) fn attempt_backend() -> Option<&'static str> {
    ATTEMPT_BACKEND.try_with(|slot| slot.get()).ok().flatten()
}

use std::time::Instant;
use whisper_rs::{
    convert_integer_to_float_audio, convert_stereo_to_mono_audio, FullParams, SamplingStrategy,
    WhisperContext, WhisperContextParameters,
};

use crate::utils::logger::*;
#[cfg(debug_assertions)]
use crate::utils::system_monitor;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use super::eager_final::native as eager_native;

pub struct Transcriber {
    pub(super) context: WhisperContext,
    cpu_profile: bool,
    /// Acceleration this loaded instance serves ("cpu" | "metal"); the
    /// attempt records it when the instance is used (plan 060.1).
    backend: &'static str,
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) eager_model: eager_native::ModelLease,
}
#[derive(Debug, Clone, PartialEq)]
pub struct WhisperTranscriptionOutput {
    pub raw_text: String,
    pub transcript_language: Option<String>,
    pub segments: Vec<crate::transcription::TranscriptionSegment>,
    pub audio_duration_ms: u64,
    pub processing_duration_ms: u64,
    pub timings: WhisperTranscriptionTimings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WhisperTranscriptionTimings {
    pub preprocessing_ms: u64,
    pub inference_ms: u64,
    pub extraction_ms: u64,
    pub total_ms: u64,
}

impl Transcriber {
    /// Acceleration label this loaded instance serves (plan 060.1).
    pub(crate) fn backend(&self) -> &'static str {
        self.backend
    }

    pub fn new(model_path: &Path, speed_mode: bool) -> Result<Self, String> {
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
            context: ctx,
            cpu_profile: true,
            backend: "cpu",
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            eager_model: eager_native::ModelLease::default(),
        })
    }

    /// Decode a 16 kHz mono f32 window for LIVE PREVIEW (plan 032 decode-ahead).
    ///
    /// Uses fast greedy sampling (preview prioritizes latency over the batch path's
    /// beam-search accuracy) and no cross-window context. Returns each segment's text
    /// plus its END timestamp in centiseconds (window-relative) — exactly what
    /// `decode_ahead::DecodeAheadBuffer::ingest` consumes. This runs on the preview
    /// decode thread against a state created fresh each call, so it never disturbs the
    /// authoritative batch decode at stop.
    pub(crate) fn decode_window(
        &self,
        samples_16k: &[f32],
        language: Option<&str>,
        should_cancel: impl Fn() -> bool + 'static,
    ) -> Result<Vec<crate::whisper::decode_ahead::DecodedSegment>, String> {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let _model = self.eager_model.preview();
        if should_cancel() {
            return Err("Transcription cancelled".into());
        }
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_no_context(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        // English default everywhere; auto-detect is intentionally not offered.
        let final_lang = match language {
            Some("auto") | None => "en",
            Some(lang) => super::languages::validate_language(Some(lang)),
        };
        params.set_language(Some(final_lang));

        let mut state = self
            .context
            .create_state()
            .map_err(|e| format!("preview state create failed: {e}"))?;
        full_with_cancel(&mut state, params, samples_16k, should_cancel)
            .map_err(|e| format!("preview decode failed: {e}"))?;

        let mut segments = Vec::new();
        for segment in state.as_iter() {
            segments.push(crate::whisper::decode_ahead::DecodedSegment {
                text: segment.to_string(),
                end_cs: segment.end_timestamp(),
            });
        }
        Ok(segments)
    }

    #[allow(dead_code)]
    pub fn transcribe_with_translation(
        &self,
        audio_path: &Path,
        language: Option<&str>,
        translate: bool,
    ) -> Result<String, String> {
        self.transcribe_with_metadata(audio_path, language, translate, || false)
            .map(|result| result.raw_text)
    }

    #[allow(dead_code)]
    pub fn transcribe_with_cancellation<F>(
        &self,
        audio_path: &Path,
        language: Option<&str>,
        translate: bool,
        should_cancel: F,
    ) -> Result<String, String>
    where
        F: Fn() -> bool + Clone + 'static,
    {
        self.transcribe_with_metadata(audio_path, language, translate, should_cancel)
            .map(|result| result.raw_text)
    }

    pub fn transcribe_with_metadata<F>(
        &self,
        audio_path: &Path,
        language: Option<&str>,
        translate: bool,
        should_cancel: F,
    ) -> Result<WhisperTranscriptionOutput, String>
    where
        F: Fn() -> bool + Clone + 'static,
    {
        self.transcribe_with_metadata_with_prompt(
            audio_path,
            language,
            translate,
            None,
            None,
            should_cancel,
        )
    }

    pub fn transcribe_with_metadata_with_prompt<F>(
        &self,
        audio_path: &Path,
        language: Option<&str>,
        translate: bool,
        initial_prompt: Option<&str>,
        audio_ctx: Option<i32>,
        should_cancel: F,
    ) -> Result<WhisperTranscriptionOutput, String>
    where
        F: Fn() -> bool + Clone + 'static,
    {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let _model = self.eager_model.final_decode();
        let transcription_start = Instant::now();
        let audio_path_str = format!("{:?}", audio_path);

        // Monitor system resources before transcription (only in debug builds)
        #[cfg(debug_assertions)]
        system_monitor::log_resources_before_operation("TRANSCRIPTION");

        log_start("TRANSCRIPTION");
        log_with_context(
            log::Level::Debug,
            "Starting transcription",
            &[
                ("audio_path", &audio_path_str),
                ("language", language.unwrap_or("auto")),
                ("translate", translate.to_string().as_str()),
                ("timestamp", chrono::Utc::now().to_rfc3339().as_str()),
            ],
        );

        // Check if file exists and is readable
        if !audio_path.exists() {
            let error = format!("Audio file does not exist: {:?}", audio_path);
            log_failed("TRANSCRIPTION", &error);
            log_with_context(
                log::Level::Debug,
                "File validation failed",
                &[
                    ("stage", "file_validation"),
                    ("audio_path", &audio_path_str),
                ],
            );
            return Err(error);
        }

        // Early cancellation check
        if should_cancel() {
            log::info!("[TRANSCRIPTION_DEBUG] Transcription cancelled before starting");
            return Err("Transcription cancelled".to_string());
        }

        let file_size = std::fs::metadata(audio_path)
            .map_err(|e| {
                let error = format!("Cannot read file metadata: {}", e);
                log_failed("TRANSCRIPTION", &error);
                log_with_context(
                    log::Level::Debug,
                    "Metadata read failed",
                    &[("stage", "metadata_read"), ("audio_path", &audio_path_str)],
                );
                error
            })?
            .len();

        log_file_operation(
            "TRANSCRIPTION_INPUT",
            &audio_path_str,
            true,
            Some(file_size),
            None,
        );

        if file_size == 0 {
            let error = "Audio file is empty (0 bytes)";
            log_failed("TRANSCRIPTION", error);
            log_with_context(
                log::Level::Debug,
                "File size check failed",
                &[("stage", "file_size_check"), ("file_size", "0")],
            );
            return Err(error.to_string());
        }

        // Read WAV file
        let audio_read_start = Instant::now();
        let mut reader = hound::WavReader::open(audio_path).map_err(|e| {
            let error = format!("Failed to open WAV file: {}", e);
            log::error!("[TRANSCRIPTION_DEBUG] {}", error);

            error
        })?;

        let spec = reader.spec();
        log::info!(
            "[TRANSCRIPTION_DEBUG] WAV spec: channels={}, sample_rate={}, bits={}",
            spec.channels,
            spec.sample_rate,
            spec.bits_per_sample
        );

        /* ----------------------------------------------
        1) read raw i16 pcm
        ---------------------------------------------- */
        let samples_i16: Vec<i16> = reader
            .samples::<i16>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Failed to read audio samples: {}", e))?;
        self.transcribe_samples(
            &samples_i16,
            spec,
            language,
            translate,
            initial_prompt,
            audio_ctx,
            should_cancel,
            (transcription_start, audio_read_start),
        )
    }

    /// The stock final's decode of normalised 16 kHz mono samples held in memory,
    /// as if they had been written to and read back from the engine WAV.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(crate) fn transcribe_canon<F>(
        &self,
        samples: &[i16],
        language: Option<&str>,
        initial_prompt: Option<&str>,
        should_cancel: F,
    ) -> Result<WhisperTranscriptionOutput, String>
    where
        F: Fn() -> bool + Clone + 'static,
    {
        let _model = self.eager_model.final_decode();
        let started = Instant::now();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        self.transcribe_samples(
            samples,
            spec,
            language,
            false,
            initial_prompt,
            None,
            should_cancel,
            (started, started),
        )
    }

    /// Decodes i16 samples in `spec`'s layout exactly as a WAV file's samples
    /// are decoded. The caller holds the final's model lease.
    #[allow(clippy::too_many_arguments)]
    fn transcribe_samples<F>(
        &self,
        samples_i16: &[i16],
        spec: hound::WavSpec,
        language: Option<&str>,
        translate: bool,
        initial_prompt: Option<&str>,
        audio_ctx: Option<i32>,
        should_cancel: F,
        (transcription_start, audio_read_start): (Instant, Instant),
    ) -> Result<WhisperTranscriptionOutput, String>
    where
        F: Fn() -> bool + Clone + 'static,
    {
        // Check cancellation after reading samples
        if should_cancel() {
            log::info!("[TRANSCRIPTION_DEBUG] Transcription cancelled after reading samples");
            return Err("Transcription cancelled".to_string());
        }

        /* ----------------------------------------------
        2) i16 → f32  (range -1.0 … 1.0)
        ---------------------------------------------- */
        let mut audio: Vec<f32> = vec![0.0; samples_i16.len()];
        convert_integer_to_float_audio(samples_i16, &mut audio).map_err(|e| e.to_string())?;

        // Check cancellation after conversion
        if should_cancel() {
            log::info!("[TRANSCRIPTION_DEBUG] Transcription cancelled after audio conversion");
            return Err("Transcription cancelled".to_string());
        }

        /* ----------------------------------------------
        3) multi-channel → mono  (Whisper needs mono)
        ---------------------------------------------- */
        if spec.channels == 2 {
            let mut mono_audio = vec![0.0; audio.len() / 2];
            convert_stereo_to_mono_audio(&audio, &mut mono_audio).map_err(|e| e.to_string())?;
            audio = mono_audio;
        } else if spec.channels > 2 {
            // Handle multi-channel audio (3, 4, 5.1, 7.1, etc.)
            log::info!(
                "[TRANSCRIPTION_DEBUG] Converting {}-channel audio to mono",
                spec.channels
            );
            audio = convert_multichannel_to_mono(&audio, spec.channels as usize)?;
        } else if spec.channels != 1 {
            return Err(format!("Invalid channel count: {}", spec.channels));
        }

        // Store original audio length before the move
        let _original_audio_length = audio.len();

        /* ----------------------------------------------
        4) Resample to 16kHz using high-quality resampler
        ---------------------------------------------- */
        // Use rubato for high-quality resampling to 16kHz
        let resampled_audio = if spec.sample_rate != 16_000 {
            use crate::audio::resampler::resample_to_16khz;

            log::info!(
                "[TRANSCRIPTION_DEBUG] Resampling audio from {} Hz to 16000 Hz",
                spec.sample_rate
            );

            resample_to_16khz(&audio, spec.sample_rate)?
        } else {
            log::info!("[TRANSCRIPTION_DEBUG] Audio already at 16kHz, no resampling needed");
            audio
        };

        // Log audio preprocessing performance
        let preprocessing_time = audio_read_start.elapsed().as_millis() as u64;
        log_performance(
            "AUDIO_PREPROCESSING",
            preprocessing_time,
            Some(&format!("samples={}", resampled_audio.len())),
        );
        log_with_context(
            log::Level::Debug,
            "Audio preprocessing complete",
            &[
                (
                    "preprocessing_time_ms",
                    preprocessing_time.to_string().as_str(),
                ),
                ("sample_rate", "16000"),
                ("channels", "1"),
                ("samples", resampled_audio.len().to_string().as_str()),
            ],
        );

        // Check cancellation after resampling
        if should_cancel() {
            log::info!("[TRANSCRIPTION_DEBUG] Transcription cancelled after resampling");
            return Err("Transcription cancelled".to_string());
        }

        log::debug!(
            "Audio ready for Whisper: {} samples at 16kHz ({:.2}s)",
            resampled_audio.len(),
            resampled_audio.len() as f32 / 16_000_f32
        );

        let samples_count = resampled_audio.len();
        let duration_seconds = samples_count as f32 / 16_000_f32;

        if samples_count < MIN_AUDIO_SAMPLES {
            let error = "Recording too short".to_string();
            log::warn!("[TRANSCRIPTION_DEBUG] {}", error);
            return Err(error);
        }

        let mut params = if self.cpu_profile {
            log::info!("[PERFORMANCE] Using CPU fast transcription profile");
            FullParams::new(SamplingStrategy::Greedy { best_of: 1 })
        } else {
            FullParams::new(SamplingStrategy::BeamSearch {
                beam_size: 5,
                patience: -1.0,
            })
        };

        // Set language - use centralized validation
        log::info!("[LANGUAGE] Received language: {:?}", language);

        let final_lang = if let Some(lang) = language {
            if lang == "auto" {
                // Auto-detect removed due to 30-second requirement, default to English
                log::info!("[LANGUAGE] Auto-detection no longer supported, defaulting to English");
                Some("en")
            } else {
                let validated = super::languages::validate_language(Some(lang));
                log::info!("[LANGUAGE] Using language: {}", validated);
                Some(validated)
            }
        } else {
            log::info!("[LANGUAGE] No language specified, using English");
            Some("en")
        };

        if let Some(lang) = final_lang {
            log::info!("[LANGUAGE] Final language set to: {}", lang);
            params.set_language(Some(lang));
        }

        // Set translate mode
        if translate {
            log::info!("[LANGUAGE] Translation mode enabled - will translate to English");
            params.set_translate(true);
        } else {
            log::info!("[LANGUAGE] Transcription mode - will transcribe in original language");
            params.set_translate(false);
        }

        // One thread per physical core where known; see whisper::threads.
        let hw = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);

        // ARM big.LITTLE optimization: On ARM64 Windows (Qualcomm Snapdragon),
        // using all cores is slower because efficiency cores drag down performance.
        // Limit to ~4 threads (performance cores only) for better speed.
        #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
        let threads = {
            let t = std::cmp::min(4, std::cmp::max(1, hw.saturating_sub(1))) as i32;
            log::info!(
                "[PERFORMANCE] ARM64: Using {} threads (limiting to perf cores, {} total available)",
                t,
                hw
            );
            t
        };

        #[cfg(not(all(target_os = "windows", target_arch = "aarch64")))]
        let threads = {
            let physical = super::threads::physical_cores();
            let t = super::threads::whisper_threads(physical, hw);
            log::info!(
                "[PERFORMANCE] Using {} threads for transcription ({:?} physical cores, {} logical)",
                t,
                physical,
                hw
            );
            t
        };

        params.set_n_threads(threads);

        params.set_no_context(self.cpu_profile);
        params.set_no_timestamps(self.cpu_profile);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

        // Suppress blank outputs to avoid empty transcriptions
        params.set_suppress_blank(true);

        // Suppress annotation-like tokens while keeping commas and sentence-ending punctuation.
        params.set_suppress_nst(true);

        // Adjust speech detection threshold
        params.set_no_speech_thold(0.6); // Default value, as higher values can cause issues

        // Quality thresholds - use more lenient values to avoid rejecting valid speech
        // Default entropy threshold is 2.4, we'll keep it default to avoid over-filtering
        params.set_entropy_thold(2.4); // Default value - prevents filtering out valid but uncertain speech

        // Use default log probability threshold to avoid being too strict
        params.set_logprob_thold(-1.0); // Default value - balanced probability requirements

        params.set_initial_prompt(initial_prompt.unwrap_or(""));

        // Even a 512-position context repeated a complete sentence on real speech.
        // Keep whisper.cpp's full model context unless explicitly overridden.
        apply_audio_ctx_override(audio_ctx, |ctx| params.set_audio_ctx(ctx));

        params.set_temperature(if self.cpu_profile { 0.0 } else { 0.2 });
        params.set_temperature_inc(0.2); // Increase by 0.2 on fallback (default)
        params.set_max_initial_ts(1.0); // Limit initial timestamp search

        // Limit segment length to prevent runaway hallucinations
        params.set_max_len(0); // 0 means no limit
        params.set_length_penalty(-1.0); // Default penalty

        // Run transcription
        log::info!("[TRANSCRIPTION_DEBUG] Creating Whisper state...");
        let mut state = self.context.create_state().map_err(|e| {
            let error = format!("Failed to create Whisper state: {}", e);
            log::error!("[TRANSCRIPTION_DEBUG] {}", error);

            error
        })?;

        let inference_start = Instant::now();
        log_start("WHISPER_INFERENCE");
        log_with_context(
            log::Level::Debug,
            "Starting Whisper inference",
            &[
                ("samples", samples_count.to_string().as_str()),
                (
                    "duration_seconds",
                    format!("{:.2}", duration_seconds).as_str(),
                ),
                ("language", language.unwrap_or("auto")),
                ("translate", translate.to_string().as_str()),
            ],
        );

        // Timestamps are off in the CPU profile, so gaps cannot be measured there.
        let gap_params = (!self.cpu_profile).then(|| params.clone());

        let inference_ms;
        match full_with_cancel(&mut state, params, &resampled_audio, should_cancel.clone()) {
            Ok(_) => {
                let inference_time = inference_start.elapsed();
                inference_ms = inference_time.as_millis() as u64;

                log_performance(
                    "WHISPER_INFERENCE",
                    inference_ms,
                    Some(&format!(
                        "audio_duration={:.2}s, samples={}",
                        duration_seconds, samples_count
                    )),
                );

                log::info!(
                    "✅ Whisper inference completed in {:.2}s",
                    inference_time.as_secs_f32()
                );
            }
            Err(e) => {
                if should_cancel() {
                    log::info!("[TRANSCRIPTION_DEBUG] Whisper inference was cancelled");
                    return Err("Transcription cancelled".to_string());
                }

                let error = format!("Whisper inference failed: {}", e);
                log_failed("WHISPER_INFERENCE", &error);
                log_with_context(
                    log::Level::Debug,
                    "Inference failed",
                    &[
                        ("samples", samples_count.to_string().as_str()),
                        (
                            "duration_seconds",
                            format!("{:.2}", duration_seconds).as_str(),
                        ),
                        (
                            "inference_time_ms",
                            inference_start.elapsed().as_millis().to_string().as_str(),
                        ),
                    ],
                );
                return Err(error);
            }
        }

        // Get text
        let text_extraction_start = Instant::now();
        log::info!("[TRANSCRIPTION_DEBUG] Getting segments from Whisper output...");
        let num_segments = state.full_n_segments();

        log::info!(
            "[TRANSCRIPTION_DEBUG] Transcription complete: {} segments",
            num_segments
        );

        let mut decoded: Vec<DecodedSpan> = state
            .as_iter()
            .map(|segment| DecodedSpan {
                text: segment.to_string(),
                start_cs: segment.start_timestamp(),
                end_cs: segment.end_timestamp(),
            })
            .collect();
        drop(state);
        if let Some(gap_params) = gap_params {
            fill_speech_gaps(
                &self.context,
                &gap_params,
                &resampled_audio,
                &mut decoded,
                &should_cancel,
            )?;
        }

        let mut text = String::new();
        let mut segments = Vec::with_capacity(decoded.len());
        for (i, segment) in decoded.into_iter().enumerate() {
            log::debug!(
                "[TRANSCRIPTION_DEBUG] Segment {}: {} chars",
                i,
                segment.text.chars().count()
            );
            text.push_str(&segment.text);
            text.push(' ');
            segments.push(crate::transcription::TranscriptionSegment {
                text: segment.text,
                start_ms: whisper_centiseconds_to_ms(segment.start_cs),
                end_ms: whisper_centiseconds_to_ms(segment.end_cs),
                speaker_id: None,
            });
        }

        let trimmed = text.trim();
        let result = transcript_text::normalize_transcript_spacing_for_language(
            trimmed,
            if translate { Some("en") } else { final_lang },
        )
        .into_owned();

        // Log text extraction performance
        let extraction_time = text_extraction_start.elapsed().as_millis() as u64;
        log_performance(
            "TEXT_EXTRACTION",
            extraction_time,
            Some(&format!(
                "segments={}, chars={}",
                num_segments,
                result.len()
            )),
        );

        let total_time = transcription_start.elapsed();

        // Log system resources after transcription (only in debug builds)
        #[cfg(debug_assertions)]
        system_monitor::log_resources_after_operation(
            "TRANSCRIPTION",
            total_time.as_millis() as u64,
        );

        if result.is_empty() {
            log_failed("TRANSCRIPTION", "Empty transcription result");
            log_with_context(
                log::Level::Debug,
                "Empty result",
                &[
                    ("segments", num_segments.to_string().as_str()),
                    ("total_time_ms", total_time.as_millis().to_string().as_str()),
                ],
            );
        } else if result == "[SOUND]" {
            log_failed("TRANSCRIPTION", "No speech detected");
            log_with_context(
                log::Level::Debug,
                "No speech",
                &[
                    ("result", "[SOUND]"),
                    ("segments", num_segments.to_string().as_str()),
                    ("total_time_ms", total_time.as_millis().to_string().as_str()),
                ],
            );
        } else {
            log_complete("TRANSCRIPTION", total_time.as_millis() as u64);
            log_with_context(
                log::Level::Debug,
                "Transcription complete",
                &[
                    ("result_length", result.len().to_string().as_str()),
                    ("segments", num_segments.to_string().as_str()),
                    (
                        "audio_duration_seconds",
                        format!("{:.2}", duration_seconds).as_str(),
                    ),
                ],
            );

            log::info!(
                "📝 Transcription success: {} chars in {:.2}s",
                result.len(),
                total_time.as_secs_f32()
            );
        }

        let transcript_language = if translate {
            Some("en".to_string())
        } else {
            final_lang.map(str::to_string)
        };

        Ok(WhisperTranscriptionOutput {
            raw_text: result,
            transcript_language,
            segments,
            audio_duration_ms: (duration_seconds * 1000.0) as u64,
            processing_duration_ms: total_time.as_millis() as u64,
            timings: WhisperTranscriptionTimings {
                preprocessing_ms: preprocessing_time,
                inference_ms,
                extraction_ms: extraction_time,
                total_ms: total_time.as_millis() as u64,
            },
        })
    }
}

pub(super) struct DecodedSpan {
    pub(super) text: String,
    pub(super) start_cs: i64,
    pub(super) end_cs: i64,
}

/// whisper.cpp can seek past the rest of a 30 s window when a decode ends early,
/// dropping the speech in it. Gaps shorter than this between segments are normal pauses.
/// Shortest audio the transcriber decodes (0.5 s at 16 kHz); shorter input is rejected.
pub(crate) const MIN_AUDIO_SAMPLES: usize = 8_000;
const GAP_GUARD_MIN_GAP_CS: i64 = 500;
/// A gap is only re-decoded when at least this many whole 20 ms frames in it are
/// as loud as the clip's speech.
const GAP_GUARD_MIN_SPEECH_FRAMES: usize = 50;
/// Recovered segments whisper.cpp itself judges as non-speech are discarded.
pub(super) const GAP_GUARD_MAX_NO_SPEECH_PROB: f32 = 0.6;
const GAP_GUARD_FRAME_SAMPLES: usize = 320;
const GAP_GUARD_MAX_GAPS: usize = 4;
/// Upper bound on extra audio decoded per dictation (two Whisper windows).
const GAP_GUARD_MAX_SAMPLES: usize = 60 * 16_000;

pub(super) fn cs_to_sample(cs: i64) -> usize {
    usize::try_from(cs).unwrap_or(0).saturating_mul(160)
}

/// Gaps between consecutive segments that are long enough and carry speech energy,
/// as (insert_index, start_cs, end_cs), within the per-dictation caps.
pub(super) fn speech_gaps(segments: &[DecodedSpan], audio: &[f32]) -> Vec<(usize, i64, i64)> {
    let frame_rms: Vec<f32> = audio
        .chunks(GAP_GUARD_FRAME_SAMPLES)
        .map(|frame| (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt())
        .collect();
    if frame_rms.is_empty() {
        return Vec::new();
    }
    let mut sorted = frame_rms.clone();
    sorted.sort_by(f32::total_cmp);
    let loud = sorted[(sorted.len() - 1) * 95 / 100];
    let mut speech: Vec<f32> = segments
        .iter()
        .filter(|segment| segment.start_cs >= 0 && segment.end_cs > segment.start_cs)
        .flat_map(|segment| {
            let from = cs_to_sample(segment.start_cs) / GAP_GUARD_FRAME_SAMPLES;
            let to = (cs_to_sample(segment.end_cs) / GAP_GUARD_FRAME_SAMPLES).min(frame_rms.len());
            frame_rms[from.min(to)..to].iter().copied()
        })
        .collect();
    speech.sort_by(f32::total_cmp);
    let speech_level = speech.get(speech.len() / 2).copied().unwrap_or(0.0);
    // Background noise in a real pause stays well below the speaker's own level.
    let threshold = (loud * 0.1).max(speech_level * 0.25).max(0.003);

    let mut gaps = Vec::new();
    let mut budget = GAP_GUARD_MAX_SAMPLES;
    for (index, pair) in segments.windows(2).enumerate() {
        let (start_cs, end_cs) = (pair[0].end_cs, pair[1].start_cs);
        if start_cs < 0 || end_cs - start_cs <= GAP_GUARD_MIN_GAP_CS {
            continue;
        }
        let (start, end) = (
            cs_to_sample(start_cs),
            cs_to_sample(end_cs).min(audio.len()),
        );
        if end <= start || end - start > budget {
            continue;
        }
        let (first, last) = (
            start.div_ceil(GAP_GUARD_FRAME_SAMPLES),
            end / GAP_GUARD_FRAME_SAMPLES,
        );
        let voiced = frame_rms[first.min(last)..last]
            .iter()
            .filter(|rms| **rms >= threshold)
            .count();
        if voiced < GAP_GUARD_MIN_SPEECH_FRAMES {
            continue;
        }
        budget -= end - start;
        gaps.push((index + 1, start_cs, end_cs));
        if gaps.len() == GAP_GUARD_MAX_GAPS {
            break;
        }
    }
    gaps
}

/// Re-decode each speech gap once and splice its segments in place. A failed
/// re-decode keeps the original segments; a cancellation stops the dictation.
fn fill_speech_gaps<F: Fn() -> bool + Clone + 'static>(
    context: &WhisperContext,
    params: &FullParams<'_, '_>,
    audio: &[f32],
    segments: &mut Vec<DecodedSpan>,
    should_cancel: &F,
) -> Result<(), String> {
    let gaps = speech_gaps(segments, audio);
    if gaps.is_empty() {
        return Ok(());
    }
    let mut filled = 0;
    for &(index, start_cs, end_cs) in gaps.iter().rev() {
        if should_cancel() {
            return Err("Transcription cancelled".to_string());
        }
        let span = &audio[cs_to_sample(start_cs)..cs_to_sample(end_cs).min(audio.len())];
        let Ok(mut state) = context.create_state() else {
            continue;
        };
        if full_with_cancel(&mut state, params.clone(), span, should_cancel.clone()).is_err() {
            if should_cancel() {
                return Err("Transcription cancelled".to_string());
            }
            continue;
        }
        let recovered: Vec<DecodedSpan> = state
            .as_iter()
            .filter(|segment| segment.no_speech_probability() < GAP_GUARD_MAX_NO_SPEECH_PROB)
            .map(|segment| DecodedSpan {
                text: segment.to_string(),
                start_cs: segment.start_timestamp(),
                end_cs: segment.end_timestamp(),
            })
            .collect();
        if splice_recovered(segments, index, start_cs, end_cs, recovered) {
            filled += 1;
        }
    }
    if should_cancel() {
        return Err("Transcription cancelled".to_string());
    }
    log::info!(
        "[WHISPER_GAP_GUARD] speech gaps={} filled={}",
        gaps.len(),
        filled
    );
    Ok(())
}

/// Insert a gap's re-decoded segments, with window-relative timestamps moved into
/// the gap and kept inside it. Returns whether anything was inserted.
pub(super) fn splice_recovered(
    segments: &mut Vec<DecodedSpan>,
    index: usize,
    start_cs: i64,
    end_cs: i64,
    recovered: Vec<DecodedSpan>,
) -> bool {
    let place = |cs: i64| (start_cs + cs.max(0)).min(end_cs);
    let recovered: Vec<DecodedSpan> = recovered
        .into_iter()
        .filter(|segment| !segment.text.trim().is_empty())
        .map(|segment| DecodedSpan {
            start_cs: place(segment.start_cs),
            end_cs: place(segment.end_cs),
            text: segment.text,
        })
        .collect();
    if recovered.is_empty() {
        return false;
    }
    segments.splice(index..index, recovered);
    true
}

/// whisper.cpp segment timestamps are centiseconds; negative values mean "unknown".
fn whisper_centiseconds_to_ms(centiseconds: i64) -> Option<u64> {
    u64::try_from(centiseconds)
        .ok()
        .and_then(|value| value.checked_mul(10))
}

fn apply_audio_ctx_override(audio_ctx: Option<i32>, mut set_audio_ctx: impl FnMut(i32)) {
    if let Some(ctx) = audio_ctx {
        log::info!("[PERFORMANCE] Using custom Whisper audio_ctx={ctx}");
        set_audio_ctx(ctx);
    } else {
        log::info!("[PERFORMANCE] Using full Whisper audio context");
    }
}

pub(super) unsafe extern "C" fn whisper_abort_callback<F: Fn() -> bool>(
    user_data: *mut std::ffi::c_void,
) -> bool {
    // SAFETY: full_with_cancel passes a live F, not a boxed trait object's address.
    let should_cancel = unsafe { &*user_data.cast::<F>() };
    should_cancel()
}

fn full_with_cancel<F: Fn() -> bool + 'static>(
    state: &mut whisper_rs::WhisperState,
    mut params: FullParams<'_, '_>,
    audio: &[f32],
    should_cancel: F,
) -> Result<(), whisper_rs::WhisperError> {
    // whisper-rs 0.16.0's safe helper casts Box<dyn FnMut()> storage to F,
    // causing undefined behavior (including spurious encoder -6) and leaking it.
    // SAFETY: this concrete F stays alive and unmoved until synchronous full()
    // returns. whisper.cpp polls on the calling thread and does not retain the
    // callback beyond full(). Neither the callback nor its data escapes here.
    unsafe {
        params.set_abort_callback(Some(whisper_abort_callback::<F>));
        params.set_abort_callback_user_data(std::ptr::from_ref(&should_cancel).cast_mut().cast());
    }
    state.full(params, audio)
}

/// Convert multi-channel audio to mono by averaging all channels
///
/// # Arguments
/// * `audio` - Interleaved audio samples (ch1, ch2, ch3, ch4, ch1, ch2, ...)
/// * `channels` - Number of channels in the audio
///
/// # Returns
/// Mono audio with averaged samples from all channels
fn convert_multichannel_to_mono(audio: &[f32], channels: usize) -> Result<Vec<f32>, String> {
    if channels == 0 {
        return Err("Channel count cannot be zero".to_string());
    }

    if channels == 1 {
        // Already mono, just return a copy
        return Ok(audio.to_vec());
    }

    let samples_per_channel = audio.len() / channels;
    let mut mono_audio = Vec::with_capacity(samples_per_channel);

    // Process each frame (set of samples across all channels)
    for i in 0..samples_per_channel {
        let mut sum = 0.0f32;

        // Sum all channels for this sample position
        for ch in 0..channels {
            let idx = i * channels + ch;
            if idx < audio.len() {
                sum += audio[idx];
            }
        }

        // Average the channels
        mono_audio.push(sum / channels as f32);
    }

    log::info!(
        "[AUDIO] Downmixed {}-channel audio to mono: {} samples -> {} samples",
        channels,
        audio.len(),
        mono_audio.len()
    );

    Ok(mono_audio)
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
impl Transcriber {
    pub(crate) fn cpu_for_test(model_path: &Path) -> Self {
        let mut params = WhisperContextParameters::default();
        params.use_gpu(false);
        Self {
            context: WhisperContext::new_with_params(model_path, params)
                .expect("CPU Whisper model"),
            cpu_profile: true,
            backend: "cpu",
            eager_model: eager_native::ModelLease::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CI runs this under Intel SDE as a Haswell (AVX2, no AVX-512) with the
    /// smallest English model and JFK's inaugural clip: the production engine
    /// path must load and transcribe on a CPU without AVX-512.
    #[test]
    #[ignore = "requires VOICETYPR_TEST_WHISPER_MODEL and VOICETYPR_TEST_SPEECH_WAV"]
    fn engine_transcribes_real_speech() {
        let model = std::env::var("VOICETYPR_TEST_WHISPER_MODEL").expect("set model path");
        let speech = std::env::var("VOICETYPR_TEST_SPEECH_WAV").expect("set speech path");
        let transcriber = Transcriber::new(Path::new(&model), false).unwrap();
        let text = transcriber
            .transcribe_with_translation(Path::new(&speech), Some("en"), false)
            .unwrap();
        assert!(
            text.to_lowercase()
                .contains("ask not what your country can do for you"),
            "{text}"
        );
    }

    #[test]
    fn audio_context_setter_is_only_called_for_explicit_override() {
        let mut calls = Vec::new();
        apply_audio_ctx_override(None, |ctx| calls.push(ctx));
        assert!(calls.is_empty());
        apply_audio_ctx_override(Some(512), |ctx| calls.push(ctx));
        assert_eq!(calls, [512]);
    }

    #[test]
    #[ignore = "requires local large-v3-turbo model and real German audio fixture"]
    fn real_german_speech_does_not_repeat_at_default_context() {
        let model = std::env::var_os("VOICETYPR_TEST_WHISPER_MODEL")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                dirs::data_dir()
                    .map(|p| p.join("com.ideaplexa.voicetypr/models/large-v3-turbo.bin"))
            });
        let fixture = std::env::var_os("VOICETYPR_TEST_AUDIO_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "/Volumes/1tb-drive/developer/oss/voicetypr-test-audio/de".into())
            .join("thorsten-00008.wav");
        let Some(model) = model.filter(|path| path.is_file()) else {
            eprintln!("Skipping: large-v3-turbo model not found");
            return;
        };
        if !fixture.is_file() {
            eprintln!("Skipping: real German fixture not found");
            return;
        }
        let transcriber = Transcriber::new(&model, false).unwrap();
        let output = transcriber
            .transcribe_with_metadata_with_prompt(&fixture, Some("de"), false, None, None, || false)
            .unwrap();
        let text = output.raw_text.to_lowercase();
        assert_eq!(
            text.matches("mueslis").count() + text.matches("müslis").count(),
            1,
            "{text}"
        );
        assert_eq!(text.matches(['.', '!', '?']).count(), 1, "{text}");
    }
    fn span(start_cs: i64, end_cs: i64) -> DecodedSpan {
        DecodedSpan {
            text: "x".to_string(),
            start_cs,
            end_cs,
        }
    }

    fn audio_with_speech(seconds: usize, speech: &[(usize, usize)]) -> Vec<f32> {
        let mut audio = vec![0.0001_f32; seconds * 16_000];
        for &(from, to) in speech {
            for (i, sample) in audio[from * 16_000..to * 16_000].iter_mut().enumerate() {
                *sample = if i % 2 == 0 { 0.2 } else { -0.2 };
            }
        }
        audio
    }

    #[test]
    fn gap_guard_finds_only_long_gaps_with_speech() {
        let audio = audio_with_speech(90, &[(0, 10), (12, 20), (25, 50), (60, 90)]);
        let segments = [
            span(0, 1000),
            span(1200, 2000),
            span(4000, 5000),
            span(6000, 9000),
        ];
        // 10-12 s is a normal pause, 20-40 s holds speech, 50-60 s is silence.
        assert_eq!(speech_gaps(&segments, &audio), vec![(2, 2000, 4000)]);
    }

    #[test]
    fn gap_guard_caps_extra_work() {
        let audio = audio_with_speech(400, &[(0, 400)]);
        let segments: Vec<DecodedSpan> = (0..10).map(|i| span(i * 4000, i * 4000 + 1000)).collect();
        // Each gap is 30 s of speech; two fill the 60 s budget.
        assert_eq!(speech_gaps(&segments, &audio).len(), 2);
        let short: Vec<DecodedSpan> = (0..10).map(|i| span(i * 1000, i * 1000 + 300)).collect();
        assert_eq!(speech_gaps(&short, &audio).len(), GAP_GUARD_MAX_GAPS);
    }

    #[test]
    fn gap_guard_ignores_noise_quieter_than_the_speaker() {
        let mut audio = audio_with_speech(60, &[(0, 10), (40, 60)]);
        for (i, sample) in audio[10 * 16_000..40 * 16_000].iter_mut().enumerate() {
            *sample = if i % 2 == 0 { 0.03 } else { -0.03 };
        }
        assert!(speech_gaps(&[span(0, 1000), span(4000, 6000)], &audio).is_empty());
    }

    #[test]
    fn recovered_segments_land_inside_their_gap() {
        let mut segments = vec![span(0, 1000), span(4000, 5000), span(8000, 9000)];
        let piece = |text: &str, start_cs, end_cs| DecodedSpan {
            text: text.to_string(),
            start_cs,
            end_cs,
        };
        assert!(splice_recovered(
            &mut segments,
            2,
            5000,
            8000,
            vec![piece("b", 100, 4000)]
        ));
        assert!(!splice_recovered(
            &mut segments,
            1,
            1000,
            4000,
            vec![piece(" ", 0, 10)]
        ));
        assert!(splice_recovered(
            &mut segments,
            1,
            1000,
            4000,
            vec![piece("a", -1, 500)]
        ));
        let placed: Vec<(&str, i64, i64)> = segments
            .iter()
            .map(|s| (s.text.as_str(), s.start_cs, s.end_cs))
            .collect();
        assert_eq!(
            placed,
            [
                ("x", 0, 1000),
                ("a", 1000, 1500),
                ("x", 4000, 5000),
                ("b", 5100, 8000),
                ("x", 8000, 9000)
            ]
        );
    }

    #[test]
    fn gap_guard_ignores_unknown_timestamps() {
        let audio = audio_with_speech(60, &[(0, 60)]);
        assert!(speech_gaps(&[span(-1, -1), span(3000, 4000)], &audio).is_empty());
    }

    #[test]
    fn whisper_centiseconds_convert_to_milliseconds() {
        assert_eq!(whisper_centiseconds_to_ms(0), Some(0));
        assert_eq!(whisper_centiseconds_to_ms(150), Some(1_500));
        assert_eq!(whisper_centiseconds_to_ms(-1), None);
    }

    #[test]
    fn native_abort_callback_reads_live_captured_token() {
        use crate::transcription::request::CancellationToken;
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };

        fn invoke<F: Fn() -> bool>(callback: &F) -> bool {
            // SAFETY: the typed callback remains borrowed for this entire call.
            unsafe { whisper_abort_callback::<F>(std::ptr::from_ref(callback).cast_mut().cast()) }
        }

        let flag = Arc::new(AtomicBool::new(false));
        let token = CancellationToken::from_arc(flag.clone());
        let callback = move || token.is_cancelled();
        assert!(!invoke(&callback));
        flag.store(true, Ordering::SeqCst);
        assert!(invoke(&callback));
        flag.store(false, Ordering::SeqCst);
        assert!(!invoke(&callback));
        drop(callback);
        assert_eq!(Arc::strong_count(&flag), 1);
    }

    #[test]
    #[ignore = "requires VOICETYPR_TEST_WHISPER_MODEL pointing to Base English weights"]
    fn real_engine_captured_cancellation_and_context_reuse() {
        use crate::transcription::request::CancellationToken;
        use std::sync::{atomic::AtomicBool, Arc};

        let model = std::env::var("VOICETYPR_TEST_WHISPER_MODEL").expect("set model path");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tests/fixtures/audio-files/test-audio.wav");
        let mut reader = hound::WavReader::open(fixture).unwrap();
        assert_eq!(reader.spec().sample_rate, 16000);
        assert_eq!(reader.spec().channels, 1);
        let audio: Vec<f32> = reader
            .samples::<i16>()
            .take(53931)
            .map(|sample| sample.unwrap() as f32 / 32768.0)
            .collect();
        assert_eq!(audio.len(), 53931);
        for use_gpu in [true, false] {
            let mut context_params = WhisperContextParameters::default();
            context_params.use_gpu(use_gpu);
            let context = WhisperContext::new_with_params(&model, context_params).unwrap();
            for cancelled in [false, true, false] {
                let flag = Arc::new(AtomicBool::new(cancelled));
                let token = CancellationToken::from_arc(flag.clone());
                let mut params = FullParams::new(SamplingStrategy::BeamSearch {
                    beam_size: 5,
                    patience: -1.0,
                });
                params.set_language(Some("en"));
                params.set_n_threads(11);
                params.set_print_progress(false);
                params.set_print_realtime(false);
                let mut state = context.create_state().unwrap();
                let result =
                    full_with_cancel(&mut state, params, &audio, move || token.is_cancelled());
                if cancelled {
                    assert!(
                        matches!(result, Err(whisper_rs::WhisperError::GenericError(-6))),
                        "{result:?}"
                    );
                } else {
                    result.unwrap();
                    let text: String = state
                        .as_iter()
                        .map(|segment| segment.to_str_lossy().unwrap().into_owned())
                        .collect();
                    assert!(text.to_lowercase().contains("testing"), "{text}");
                }
                assert_eq!(Arc::strong_count(&flag), 1, "callback capture leaked");
            }
        }
    }

    #[test]
    fn test_convert_multichannel_to_mono() {
        // Test 4-channel audio downmixing
        // Simulating interleaved 4-channel audio: [ch1, ch2, ch3, ch4, ch1, ch2, ...]
        let four_channel_audio = vec![
            1.0, 2.0, 3.0, 4.0, // Frame 1: channels 1-4
            5.0, 6.0, 7.0, 8.0, // Frame 2: channels 1-4
            -1.0, -2.0, -3.0, -4.0, // Frame 3: channels 1-4
        ];

        let result = convert_multichannel_to_mono(&four_channel_audio, 4).unwrap();

        // Expected: average of each frame's channels
        // Frame 1: (1+2+3+4)/4 = 2.5
        // Frame 2: (5+6+7+8)/4 = 6.5
        // Frame 3: (-1-2-3-4)/4 = -2.5
        assert_eq!(result.len(), 3);
        assert!((result[0] - 2.5).abs() < 0.001);
        assert!((result[1] - 6.5).abs() < 0.001);
        assert!((result[2] - (-2.5)).abs() < 0.001);
    }

    #[test]
    fn test_convert_stereo_passthrough() {
        // Test that mono audio passes through unchanged
        let mono_audio = vec![1.0, 2.0, 3.0, 4.0];
        let result = convert_multichannel_to_mono(&mono_audio, 1).unwrap();
        assert_eq!(result, mono_audio);
    }

    #[test]
    fn test_convert_invalid_channels() {
        // Test that zero channels returns an error
        let audio = vec![1.0, 2.0];
        let result = convert_multichannel_to_mono(&audio, 0);
        assert!(result.is_err());
    }
    #[test]
    fn attempt_backend_is_none_outside_any_scope() {
        // A failure event emitted without a scoped attempt (the scope wraps
        // the spawned decode future) must observe NO backend — never a
        // previous task's — so the report omits the tag instead of guessing.
        assert_eq!(attempt_backend(), None);
        record_attempt_backend("sidecar"); // no-op: no scope on this task
        assert_eq!(attempt_backend(), None);
    }

    #[tokio::test]
    async fn failed_cold_initialization_records_cpu_fallback() {
        let directory = tempfile::tempdir().unwrap();
        let missing_model = directory.path().join("missing-model.bin");
        // Whisper opens the model before initializing any device. A missing
        // file exercises real initialization failure without GPU/model assets.
        ATTEMPT_BACKEND
            .scope(std::cell::Cell::new(None), async {
                assert!(Transcriber::new(&missing_model, false).is_err());
                // On Apple Silicon the Metal attempt fails first, then CPU;
                // other platforms attempt CPU directly.
                assert_eq!(attempt_backend(), Some("cpu"));
            })
            .await;
        assert_eq!(attempt_backend(), None);
    }

    #[tokio::test]
    async fn failed_unscoped_preload_does_not_change_recording_backend() {
        let directory = tempfile::tempdir().unwrap();
        let missing_model = directory.path().join("missing-model.bin");
        ATTEMPT_BACKEND
            .scope(std::cell::Cell::new(Some("sidecar")), async {
                tokio::spawn(async move {
                    assert_eq!(attempt_backend(), None);
                    assert!(Transcriber::new(&missing_model, false).is_err());
                    assert_eq!(attempt_backend(), None);
                })
                .await
                .unwrap();
                assert_eq!(attempt_backend(), Some("sidecar"));
            })
            .await;
    }

    #[tokio::test]
    async fn concurrent_scoped_attempts_have_isolated_tags() {
        // Two overlapping transcription attempts must never observe each
        // other's backend: the tag is task-local state, not process-global.
        let first = tokio::spawn(ATTEMPT_BACKEND.scope(std::cell::Cell::new(None), async {
            record_attempt_backend("sidecar");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            attempt_backend()
        }));
        let second = tokio::spawn(ATTEMPT_BACKEND.scope(std::cell::Cell::new(None), async {
            record_attempt_backend("cpu");
            attempt_backend()
        }));

        assert_eq!(first.await.unwrap(), Some("sidecar"));
        assert_eq!(second.await.unwrap(), Some("cpu"));
    }

    #[tokio::test]
    async fn scoped_attempt_starts_empty_and_records_before_read() {
        // The scope starts empty; only an actual backend selection records it.
        let outcome = ATTEMPT_BACKEND
            .scope(std::cell::Cell::new(None), async {
                let before = attempt_backend();
                record_attempt_backend("metal");
                (before, attempt_backend())
            })
            .await;
        assert_eq!(outcome, (None, Some("metal")));
    }
}
