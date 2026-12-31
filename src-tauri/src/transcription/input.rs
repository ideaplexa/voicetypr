//! Prepare once, before the engine clock starts. Only in-process Whisper can
//! consume PCM. Preserve the original input for retries and the Vulkan sidecar.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use voicetypr_speech::{AudioPayload, SealedCapture, MAX_PCM_SAMPLES};

use super::engines::ActiveEngineSelection;
use super::error::{from_local_engine_string, TranscriptionError, TranscriptionErrorCode};
use super::request::{QueueWait, TranscriptionAudio};
use super::TranscriptionSource;
use crate::recording::file_jobs::{normalize, TempAudio};

pub(crate) enum PreparedInput<'a> {
    File(PathBuf),
    Owned(TempAudio),
    Pcm {
        samples: Arc<[i16]>,
        fallback: &'a TranscriptionAudio,
    },
}

impl<'a> PreparedInput<'a> {
    pub(super) async fn prepare(
        audio: &'a TranscriptionAudio,
        active: &ActiveEngineSelection,
        queue: QueueWait,
        source: TranscriptionSource,
    ) -> Result<Self, TranscriptionError> {
        // Upload windowing requires a seekable file, even for Whisper.
        if matches!(active, ActiveEngineSelection::Whisper { .. }) && queue != QueueWait::FileDialog
        {
            let capture = match audio {
                TranscriptionAudio::Path { .. } => None,
                TranscriptionAudio::Normalized { capture, .. } => Some(capture.clone()),
                TranscriptionAudio::Bytes { bytes, .. } => inline_pcm(bytes),
            };
            if let Some(AudioPayload::Pcm16kMono(samples)) =
                capture.as_ref().map(SealedCapture::payload)
            {
                return Ok(Self::Pcm {
                    samples: samples.clone(),
                    fallback: audio,
                });
            }
        }
        let staged = Self::stage(audio, source)?;
        if matches!(
            active,
            ActiveEngineSelection::TinyAsr
                | ActiveEngineSelection::Whisper { .. }
                | ActiveEngineSelection::Parakeet { .. }
        ) {
            let path = staged.path(source)?;
            if !is_normalized_wav(path) {
                let out = normalize(path.to_owned())
                    .await
                    .map_err(|e| from_local_engine_string(&e, source))?;
                return Ok(Self::Owned(out));
            }
        }
        Ok(staged)
    }

    fn stage(
        audio: &TranscriptionAudio,
        source: TranscriptionSource,
    ) -> Result<Self, TranscriptionError> {
        match audio {
            TranscriptionAudio::Path { path, .. } | TranscriptionAudio::Normalized { path, .. } => {
                Ok(Self::File(path.clone()))
            }
            TranscriptionAudio::Bytes { bytes, .. } => {
                let temp = TempAudio::new().map_err(|e| stage_error(source, "temp create", e))?;
                std::fs::write(temp.path(), bytes)
                    .map_err(|e| stage_error(source, "temp write", e))?;
                Ok(Self::Owned(temp))
            }
        }
    }

    /// Only PCM needs a fallback. Its source is already a normalized WAV.
    pub(super) fn file_fallback(
        &self,
        source: TranscriptionSource,
    ) -> Result<Option<Self>, TranscriptionError> {
        match self {
            Self::Pcm { fallback, .. } => Self::stage(fallback, source).map(Some),
            _ => Ok(None),
        }
    }

    pub(super) fn path(&self, source: TranscriptionSource) -> Result<&Path, TranscriptionError> {
        match self {
            Self::File(path) => Ok(path),
            Self::Owned(temp) => Ok(temp.path()),
            Self::Pcm { .. } => Err(TranscriptionError::new(
                TranscriptionErrorCode::Internal,
                source,
                "This engine requires an audio file",
            )),
        }
    }

    pub(super) fn whisper_payload(&self) -> AudioPayload {
        match self {
            Self::File(path) => AudioPayload::File(path.clone()),
            Self::Owned(temp) => AudioPayload::File(temp.path().to_owned()),
            Self::Pcm { samples, .. } => AudioPayload::Pcm16kMono(samples.clone()),
        }
    }
}

fn normalized(spec: hound::WavSpec) -> bool {
    spec.sample_rate == 16_000
        && spec.channels == 1
        && spec.bits_per_sample == 16
        && spec.sample_format == hound::SampleFormat::Int
}

pub(super) fn is_normalized_wav(path: &Path) -> bool {
    hound::WavReader::open(path).is_ok_and(|reader| normalized(reader.spec()))
}

fn inline_pcm(bytes: &[u8]) -> Option<SealedCapture> {
    let mut reader = hound::WavReader::new(bytes).ok()?;
    let count = reader.len() as usize;
    if !normalized(reader.spec()) || count > MAX_PCM_SAMPLES || count > bytes.len() / 2 {
        return None;
    }
    let samples = reader
        .samples::<i16>()
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    SealedCapture::pcm16k_mono(samples, 0).ok()
}

fn stage_error(source: TranscriptionSource, what: &str, err: std::io::Error) -> TranscriptionError {
    TranscriptionError::new(
        TranscriptionErrorCode::Internal,
        source,
        "Failed to stage audio for transcription",
    )
    .with_detail(format!("{what}: {}", err.kind()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: TranscriptionSource = TranscriptionSource::AudioBytes;

    fn whisper() -> ActiveEngineSelection {
        ActiveEngineSelection::Whisper {
            model_name: "base".into(),
            model_path: PathBuf::new(),
        }
    }

    fn wav(rate: u32) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mut writer = hound::WavWriter::new(
            &mut bytes,
            hound::WavSpec {
                channels: 1,
                sample_rate: rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for sample in [i16::MIN, 0, i16::MAX] {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        bytes.into_inner()
    }

    #[tokio::test]
    async fn inline_whisper_has_no_file_until_a_retry_needs_one() {
        let bytes = wav(16_000);
        let audio = TranscriptionAudio::Bytes {
            bytes: bytes.clone(),
            format_hint: None,
        };
        let input = PreparedInput::prepare(&audio, &whisper(), QueueWait::Counted, SOURCE)
            .await
            .unwrap();
        assert!(input.path(SOURCE).is_err());
        let AudioPayload::Pcm16kMono(samples) = input.whisper_payload() else {
            panic!("expected PCM");
        };
        assert_eq!(&*samples, &[i16::MIN, 0, i16::MAX]);
        let retry = input.file_fallback(SOURCE).unwrap().unwrap();
        let path = retry.path(SOURCE).unwrap().to_owned();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        drop(retry);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn desktop_retry_reuses_history_and_other_engines_and_uploads_keep_files() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), wav(16_000)).unwrap();
        let audio = TranscriptionAudio::desktop(file.path().to_owned(), inline_pcm(&wav(16_000)));
        let input = PreparedInput::prepare(&audio, &whisper(), QueueWait::Take(1), SOURCE)
            .await
            .unwrap();
        assert!(matches!(input, PreparedInput::Pcm { .. }));
        let retry = input.file_fallback(SOURCE).unwrap().unwrap();
        assert_eq!(retry.path(SOURCE).unwrap(), file.path());
        drop(retry);
        for (engine, queue) in [
            (
                ActiveEngineSelection::Parakeet {
                    model_name: "local".into(),
                },
                QueueWait::Take(1),
            ),
            (whisper(), QueueWait::FileDialog),
        ] {
            let input = PreparedInput::prepare(&audio, &engine, queue, SOURCE)
                .await
                .unwrap();
            assert_eq!(input.path(SOURCE).unwrap(), file.path());
        }
        assert!(file.path().exists());
    }

    #[test]
    fn invalid_or_non_normalized_bytes_use_the_existing_decoder() {
        assert!(inline_pcm(&wav(48_000)).is_none());
        assert!(inline_pcm(b"not audio").is_none());
        let mut bytes = wav(16_000);
        bytes.pop();
        assert!(inline_pcm(&bytes).is_none());
        bytes[40..44].copy_from_slice(&((MAX_PCM_SAMPLES as u32 + 1) * 2).to_le_bytes());
        assert!(inline_pcm(&bytes).is_none());
    }
}
