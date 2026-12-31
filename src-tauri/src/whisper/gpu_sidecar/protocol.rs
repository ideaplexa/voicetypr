#![cfg_attr(not(target_os = "windows"), allow(dead_code, unused_imports))]

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::diagnostics::classify_gpu_error;
use crate::transcription::TranscriptionSegment;

pub(super) const CONTROL_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const DEFAULT_TRANSCRIPTION_TIMEOUT: Duration = Duration::from_secs(180);
pub(super) const MIN_TRANSCRIPTION_TIMEOUT_SECS: u64 = 180;
pub(super) const MAX_TRANSCRIPTION_TIMEOUT_SECS: u64 = 30 * 60;

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum SidecarRequest<'a> {
    Probe {
        id: u64,
        model_path: &'a str,
    },
    Transcribe {
        id: u64,
        model_path: &'a str,
        audio_path: &'a str,
        language: Option<&'a str>,
        translate: bool,
        initial_prompt: Option<&'a str>,
    },
}

impl<'a> SidecarRequest<'a> {
    pub(super) fn model_path(&self) -> &'a str {
        match self {
            Self::Probe { model_path, .. } | Self::Transcribe { model_path, .. } => model_path,
        }
    }

    pub(super) fn id(&self) -> u64 {
        match self {
            Self::Probe { id, .. } | Self::Transcribe { id, .. } => *id,
        }
    }

    pub(super) fn kind(&self) -> &'static str {
        match self {
            Self::Probe { .. } => "probe",
            Self::Transcribe { .. } => "transcription",
        }
    }

    pub(super) fn response_timeout(&self) -> Duration {
        match self {
            Self::Probe { .. } => CONTROL_REQUEST_TIMEOUT,
            Self::Transcribe { audio_path, .. } => transcription_timeout(Path::new(audio_path)),
        }
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct SidecarSegment {
    pub(super) start: f64,
    pub(super) end: f64,
    pub(super) text: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum SidecarResponse {
    Health {
        id: u64,
        ok: bool,
        #[allow(dead_code)]
        backend: String,
    },
    Probe {
        id: u64,
        ok: bool,
        backend: String,
        load_time_ms: u64,
        #[serde(default)]
        probe_encode_ms: Option<u64>,
    },
    Transcription {
        id: u64,
        ok: bool,
        backend: String,
        text: String,
        transcript_language: Option<String>,
        segments: Vec<SidecarSegment>,
        audio_duration_ms: u64,
        processing_duration_ms: u64,
    },
    Shutdown {
        id: u64,
        ok: bool,
        #[allow(dead_code)]
        backend: String,
    },
    Error {
        id: u64,
        ok: bool,
        code: String,
        message: String,
    },
}

impl SidecarResponse {
    pub(super) fn id(&self) -> u64 {
        match self {
            Self::Health { id, .. }
            | Self::Probe { id, .. }
            | Self::Transcription { id, .. }
            | Self::Shutdown { id, .. }
            | Self::Error { id, .. } => *id,
        }
    }

    /// The variant alone: its fields can hold a transcript.
    pub(super) fn kind(&self) -> &'static str {
        match self {
            Self::Health { .. } => "health",
            Self::Probe { .. } => "probe",
            Self::Transcription { .. } => "transcription",
            Self::Shutdown { .. } => "shutdown",
            Self::Error { .. } => "error",
        }
    }

    pub(super) fn ok(&self) -> bool {
        match self {
            Self::Health { ok, .. }
            | Self::Probe { ok, .. }
            | Self::Transcription { ok, .. }
            | Self::Shutdown { ok, .. }
            | Self::Error { ok, .. } => *ok,
        }
    }
}

pub(super) fn sidecar_segments_to_transcription_segments(
    segments: Vec<SidecarSegment>,
) -> Vec<TranscriptionSegment> {
    segments
        .into_iter()
        .map(|segment| TranscriptionSegment {
            text: segment.text,
            start_ms: seconds_to_duration_ms(segment.start),
            end_ms: seconds_to_duration_ms(segment.end),
            speaker_id: None,
        })
        .collect()
}

pub(super) fn seconds_to_duration_ms(seconds: f64) -> Option<u64> {
    if !seconds.is_finite() || seconds < 0.0 {
        None
    } else {
        Some((seconds * 1000.0) as u64)
    }
}

/// Serde quotes what it could not parse, so report only where it failed.
pub(super) fn parse_response(line: &str) -> Result<SidecarResponse, String> {
    serde_json::from_str::<SidecarResponse>(line).map_err(|err| {
        format!(
            "failed to parse Vulkan sidecar response: {:?} error at column {}; response_bytes={}",
            err.classify(),
            err.column(),
            line.len()
        )
    })
}

/// The codes the Vulkan sidecar sends with an error.
pub(super) const SIDECAR_ERROR_CODES: [&str; 9] = [
    "cancelled",
    "stdin_read_failed",
    "invalid_request",
    "probe_failed",
    "context_failed",
    "transcription_failed",
    "no_suitable_gpu",
    "gpu_unsuitable",
    "cpu_isa_unsupported",
];

/// The sidecar's error as its known code and a fixed line for the diagnostic
/// its text maps to. The text itself never travels: whisper and OS errors can
/// name the model or audio file, in any quoting.
pub(super) fn sidecar_error(code: &str, message: &str) -> String {
    let known = SIDECAR_ERROR_CODES
        .iter()
        .find(|known| **known == code)
        .copied()
        .unwrap_or("unknown_code");
    let diagnostic_line = match classify_gpu_error(&[code, message].join(": ")).code {
        "cpu_isa_unsupported" => "CPU lacks required AVX2/FMA/F16C instruction support",
        "gpu_unsuitable" => "GPU is too slow or unsuitable for Vulkan acceleration",
        "no_suitable_gpu" => "no suitable GPU for Vulkan acceleration",
        "model_missing" => "select or download a local Whisper model",
        "vulkan_loader_missing" => "Vulkan loader missing",
        "sidecar_missing" => "the sidecar was not started",
        "sidecar_protocol_error" => "failed to parse its request",
        "sidecar_timeout" => "timed out",
        "vulkan_device_missing" => "no Vulkan device",
        "driver_or_runtime_failed" => "Vulkan backend init failed",
        _ => "GPU error",
    };
    format!("Vulkan sidecar {known}: {diagnostic_line}")
}

fn transcription_timeout(audio_path: &Path) -> Duration {
    wav_duration_seconds(audio_path)
        .map(transcription_timeout_for_duration)
        .unwrap_or(DEFAULT_TRANSCRIPTION_TIMEOUT)
}

pub(super) fn transcription_timeout_for_duration(duration_secs: f64) -> Duration {
    if !duration_secs.is_finite() || duration_secs <= 0.0 {
        return DEFAULT_TRANSCRIPTION_TIMEOUT;
    }

    let timeout_secs = (duration_secs.ceil() as u64)
        .saturating_mul(4)
        .saturating_add(60)
        .clamp(
            MIN_TRANSCRIPTION_TIMEOUT_SECS,
            MAX_TRANSCRIPTION_TIMEOUT_SECS,
        );
    Duration::from_secs(timeout_secs)
}

fn wav_duration_seconds(audio_path: &Path) -> Option<f64> {
    let reader = hound::WavReader::open(audio_path).ok()?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 {
        return None;
    }

    let frames = reader.duration() as f64;
    Some(frames / f64::from(spec.sample_rate))
}
