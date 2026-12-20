use crate::transcription::{TranscriptionJob, TranscriptionSource, TranscriptionTask};
use hound::{SampleFormat, WavSpec, WavWriter};
use std::path::Path;

pub(super) fn sample_job() -> TranscriptionJob {
    TranscriptionJob {
        source: TranscriptionSource::DesktopRecording,
        engine: "whisper".to_string(),
        model: "base".to_string(),
        spoken_language: None,
        task: TranscriptionTask::Transcribe,
    }
}

pub(super) fn write_wav(path: &Path, sample_rate: u32, channels: u16, secs: f32) {
    let spec = WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer = WavWriter::create(path, spec).unwrap();
    let frames = (secs * sample_rate as f32) as usize;
    for _ in 0..frames {
        for _ in 0..channels {
            writer.write_sample(0i16).unwrap();
        }
    }
    writer.finalize().unwrap();
}
