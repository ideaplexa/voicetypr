use std::time::Instant;

use voicetypr_speech::AudioPayload;
use whisper_rs::{FullParams, SamplingStrategy};

use crate::utils::logger::*;
#[cfg(debug_assertions)]
use crate::utils::system_monitor;

use super::gaps::{fill_speech_gaps, DecodedSpan, MIN_AUDIO_SAMPLES};
use super::support::{apply_audio_ctx_override, full_with_cancel, whisper_centiseconds_to_ms};
use super::{Transcriber, WhisperTranscriptionOutput, WhisperTranscriptionTimings};

pub(super) fn prepare_decode<'a>(
    mut params: FullParams<'a, 'static>,
    cpu_profile: bool,
) -> (FullParams<'a, 'static>, Option<FullParams<'a, 'static>>) {
    // Reset prompt history at call entry, including each reverse-order gap decode.
    params.set_no_context(true);
    // Positive temperatures switch whisper.cpp from beam search to sampling.
    params.set_temperature(0.0);
    params.set_temperature_inc(0.2);
    // Without timestamps the CPU profile cannot measure gaps.
    params.set_no_timestamps(cpu_profile);
    let gaps = (!cpu_profile).then(|| params.clone());
    (params, gaps)
}

impl Transcriber {
    pub(crate) fn transcribe_payload<F>(
        &self,
        payload: &AudioPayload,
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

        // Monitor system resources before transcription (only in debug builds)
        #[cfg(debug_assertions)]
        system_monitor::log_resources_before_operation("TRANSCRIPTION");

        log_start("TRANSCRIPTION");
        log_with_context(
            log::Level::Debug,
            "Starting transcription",
            &[
                ("language", language.unwrap_or("auto")),
                ("translate", translate.to_string().as_str()),
                ("timestamp", chrono::Utc::now().to_rfc3339().as_str()),
            ],
        );

        let audio_read_start = Instant::now();
        let resampled_audio = Self::prepare_audio(payload, &should_cancel)?;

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

        params.set_max_initial_ts(1.0); // Limit initial timestamp search

        // Limit segment length to prevent runaway hallucinations
        params.set_max_len(0); // 0 means no limit
        params.set_length_penalty(-1.0); // Default penalty

        // Run transcription
        log::info!("[TRANSCRIPTION_DEBUG] Acquiring Whisper state...");
        let mut state = self.take_or_create_state().map_err(|e| {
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

        let (params, gap_params) = prepare_decode(params, self.cpu_profile);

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
        let mut reusable_state = Some(state);
        if let Some(gap_params) = gap_params {
            fill_speech_gaps(
                &self.context,
                &mut reusable_state,
                &gap_params,
                &resampled_audio,
                &mut decoded,
                &should_cancel,
            )?;
        }
        if let Some(state) = reusable_state {
            self.return_reusable_state(state);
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
