use voicetypr_speech::AudioPayload;
use whisper_rs::{convert_integer_to_float_audio, convert_stereo_to_mono_audio};

use super::Transcriber;

impl Transcriber {
    pub(super) fn prepare_audio(
        payload: &AudioPayload,
        should_cancel: impl Fn() -> bool,
    ) -> Result<Vec<f32>, String> {
        if should_cancel() {
            return Err("Transcription cancelled".to_string());
        }
        let file_samples;
        let (samples_i16, channels, sample_rate): (&[i16], u16, u32) = match payload {
            AudioPayload::Pcm16kMono(samples) => (samples, 1, 16_000),
            AudioPayload::File(audio_path) => {
                if !audio_path.exists() {
                    return Err("Audio file does not exist".to_string());
                }
                let file_size = std::fs::metadata(audio_path)
                    .map_err(|e| format!("Cannot read file metadata: {e}"))?
                    .len();
                if file_size == 0 {
                    return Err("Audio file is empty (0 bytes)".to_string());
                }

                let mut reader = hound::WavReader::open(audio_path)
                    .map_err(|e| format!("Failed to open WAV file: {e}"))?;
                let spec = reader.spec();
                file_samples = reader
                    .samples::<i16>()
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| format!("Failed to read audio samples: {e}"))?;
                (&file_samples, spec.channels, spec.sample_rate)
            }
        };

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
        if channels == 2 {
            let mut mono_audio = vec![0.0; audio.len() / 2];
            convert_stereo_to_mono_audio(&audio, &mut mono_audio).map_err(|e| e.to_string())?;
            audio = mono_audio;
        } else if channels > 2 {
            // Handle multi-channel audio (3, 4, 5.1, 7.1, etc.)
            log::info!(
                "[TRANSCRIPTION_DEBUG] Converting {}-channel audio to mono",
                channels
            );
            audio = convert_multichannel_to_mono(&audio, channels as usize)?;
        } else if channels != 1 {
            return Err(format!("Invalid channel count: {}", channels));
        }

        /* ----------------------------------------------
        4) Resample to 16kHz using high-quality resampler
        ---------------------------------------------- */
        // Use rubato for high-quality resampling to 16kHz
        let resampled_audio = if sample_rate != 16_000 {
            use crate::audio::resampler::resample_to_16khz;

            log::info!(
                "[TRANSCRIPTION_DEBUG] Resampling audio from {} Hz to 16000 Hz",
                sample_rate
            );

            resample_to_16khz(&audio, sample_rate)?
        } else {
            log::info!("[TRANSCRIPTION_DEBUG] Audio already at 16kHz, no resampling needed");
            audio
        };

        Ok(resampled_audio)
    }
}

/// Convert multi-channel audio to mono by averaging all channels
///
/// # Arguments
/// * `audio` - Interleaved audio samples (ch1, ch2, ch3, ch4, ch1, ch2, ...)
/// * `channels` - Number of channels in the audio
///
/// # Returns
/// Mono audio with averaged samples from all channels
pub(super) fn convert_multichannel_to_mono(
    audio: &[f32],
    channels: usize,
) -> Result<Vec<f32>, String> {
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
