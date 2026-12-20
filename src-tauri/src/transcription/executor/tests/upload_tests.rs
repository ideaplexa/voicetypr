use super::decode_windows;
use crate::transcription::request::CancellationToken;
use crate::transcription::{
    TranscriptionJob, TranscriptionResult, TranscriptionSource, TranscriptionTask,
};
use hound::{SampleFormat, WavSpec, WavWriter};
use std::path::Path;
use std::time::Duration;
use tempfile::NamedTempFile;

#[tokio::test]
async fn a_windowed_upload_returns_every_windows_text_in_order() {
    // Four 4.1 s spans of speech, each at its own constant level, with a
    // 0.4 s pause after each: 5 s windows cut in the pauses, one span per
    // window, and a window's level names the span it holds.
    const RATE: usize = 16_000;
    const SPANS: usize = 4;
    let level = |span: usize| (span as i16 + 1) * 1_000;
    let file = NamedTempFile::new().unwrap();
    {
        let spec = WavSpec {
            channels: 1,
            sample_rate: RATE as u32,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut writer = WavWriter::create(file.path(), spec).unwrap();
        for span in 0..SPANS {
            for _ in 0..RATE * 41 / 10 {
                writer.write_sample(level(span)).unwrap();
            }
            for _ in 0..RATE * 4 / 10 {
                writer.write_sample(0i16).unwrap();
            }
        }
        writer.finalize().unwrap();
    }
    let windows = crate::transcription::upload_windows::Windows::open_with(file.path(), RATE * 5)
        .unwrap()
        .unwrap();
    let job = TranscriptionJob {
        source: TranscriptionSource::AudioFile,
        engine: "whisper".into(),
        model: "base".into(),
        spoken_language: None,
        task: TranscriptionTask::Transcribe,
    };
    // The fake engine names the span whose audio it was given.
    let heard = |path: &Path| -> String {
        let loudest = hound::WavReader::open(path)
            .unwrap()
            .samples::<i16>()
            .map(|sample| sample.unwrap())
            .max()
            .unwrap();
        let spans = (0..SPANS)
            .filter(|&span| level(span) == loudest)
            .map(|span| format!("w{span}"))
            .collect::<Vec<_>>();
        assert_eq!(spans.len(), 1, "one span per window");
        spans[0].clone()
    };
    let mut seen_previous = Vec::new();
    let joined = decode_windows(
        windows,
        &job,
        &CancellationToken::new(),
        TranscriptionSource::AudioFile,
        |path, previous| {
            seen_previous.push(previous);
            let result = TranscriptionResult::new(&job, heard(&path));
            async move { Ok((result, Duration::ZERO)) }
        },
    )
    .await
    .unwrap();
    let expected = (0..SPANS)
        .map(|span| format!("w{span}"))
        .collect::<Vec<_>>();
    assert_eq!(joined.raw_text, "w0 w1 w2 w3");
    assert_eq!(joined.raw_text, expected.join(" "));
    let mut previous = vec![String::new()];
    previous.extend(expected[..SPANS - 1].iter().cloned());
    assert_eq!(seen_previous, previous, "each window sees the one before");
}
