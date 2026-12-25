use crate::recording::file_jobs::TempAudio;
use crate::transcription::upload_windows;
use std::path::Path;

/// A LAN request's audio, ready to decode: cut into windows when it is long,
/// normalised first when it is in another format.
pub(super) struct LanAudio {
    pub(super) windows: Result<Option<upload_windows::Windows>, String>,
    /// The normalised copy every decode reads, when the input needed one.
    pub(super) normalized: Option<TempAudio>,
}

impl LanAudio {
    pub(super) fn prepare(path: &Path) -> Self {
        let windows = upload_windows::Windows::open(path);
        if windows.is_ok() {
            return Self {
                windows,
                normalized: None,
            };
        }
        let Ok(audio) = TempAudio::new() else {
            return Self {
                windows,
                normalized: None,
            };
        };
        if crate::audio::decode::normalize_to_wav(path, audio.path()).is_err() {
            return Self {
                windows,
                normalized: None,
            };
        }
        Self {
            windows: upload_windows::Windows::open(audio.path()),
            normalized: Some(audio),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_lan_file_in_another_format_decodes_from_its_normalised_copy() {
        let input = TempAudio::new().unwrap();
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(input.path(), spec).unwrap();
        for at in 0..44_100 * 2 {
            writer.write_sample(((at % 200) as i16 - 100) * 50).unwrap();
        }
        writer.finalize().unwrap();

        let prepared = LanAudio::prepare(input.path());
        assert!(
            matches!(prepared.windows, Ok(None)),
            "one second fits in a window"
        );
        let normalized = prepared.normalized.expect("the input is normalised");
        assert_ne!(normalized.path(), input.path());
        let spec = hound::WavReader::open(normalized.path()).unwrap().spec();
        assert_eq!((spec.sample_rate, spec.channels), (16_000, 1));
    }
}
