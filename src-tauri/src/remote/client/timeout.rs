use super::types::TranscriptionSource;

/// Calculate timeout in milliseconds based on audio duration and source
///
/// For live recordings:
/// - Base: 30 seconds
/// - Plus: 2x the audio duration
/// - Maximum: 2 minutes (120 seconds)
///
/// For uploads:
/// - Base: 60 seconds
/// - Plus: 3x the audio duration
/// - No maximum (long files need long timeouts)
pub fn calculate_timeout_ms(audio_duration_ms: u64, source: TranscriptionSource) -> u64 {
    match source {
        TranscriptionSource::LiveRecording => {
            // Base 30s + 2x duration, capped at 2 minutes
            let timeout = 30_000u64.saturating_add(audio_duration_ms.saturating_mul(2));
            timeout.min(120_000)
        }
        TranscriptionSource::Upload => {
            // Base 60s + 3x duration, no cap
            60_000u64.saturating_add(audio_duration_ms.saturating_mul(3))
        }
    }
}

pub fn timeout_ms_for_wav_file(audio_path: &str, source: TranscriptionSource) -> u64 {
    match wav_duration_ms(audio_path) {
        Ok(duration_ms) => calculate_timeout_ms(duration_ms, source),
        Err(reason) => {
            log::warn!("[Remote Client] {reason}; using base timeout");
            calculate_timeout_ms(0, source)
        }
    }
}

/// The recording's length, or why it could not be read. The reason never
/// names the file: recordings live under the user's home folder.
pub(super) fn wav_duration_ms(audio_path: &str) -> Result<u64, String> {
    let reader = hound::WavReader::open(audio_path)
        .map_err(|e| format!("Could not inspect audio duration: {e}"))?;
    let spec = reader.spec();
    if spec.channels == 0 || spec.sample_rate == 0 {
        return Err("Invalid WAV metadata".to_string());
    }
    let frames = reader.duration() as u64 / spec.channels as u64;
    Ok(frames.saturating_mul(1000) / spec.sample_rate as u64)
}
