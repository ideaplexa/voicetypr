use crate::CaptureError;
use std::path::PathBuf;
use std::sync::Arc;

/// Per-capture PCM ceiling: 128 MiB at two bytes per sample.
pub const MAX_PCM_SAMPLES: usize = 128 * 1024 * 1024 / size_of::<i16>();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleCoverage {
    pub accepted_samples: u64,
    pub dropped_samples: u64,
    /// Exclusive end of the selected audio, in the same units as accepted_samples.
    pub cutoff_sample: u64,
    pub sample_rate_hz: u32,
    pub channels: u16,
}

#[derive(Clone)]
pub enum AudioPayload {
    Pcm16kMono(Arc<[i16]>),
    File(PathBuf),
}

/// Immutable once built. File lifetime and spill decisions belong to the host.
#[derive(Clone)]
pub struct SealedCapture {
    payload: AudioPayload,
    coverage: SampleCoverage,
}

impl std::fmt::Debug for SealedCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealedCapture")
            .field("coverage", &self.coverage)
            .finish_non_exhaustive()
    }
}

impl SealedCapture {
    pub fn pcm16k_mono(samples: Vec<i16>, dropped_samples: u64) -> Result<Self, CaptureError> {
        Self::check_size(samples.len())?;
        let accepted_samples = samples.len() as u64;
        Ok(Self {
            payload: AudioPayload::Pcm16kMono(samples.into()),
            coverage: SampleCoverage {
                accepted_samples,
                dropped_samples,
                cutoff_sample: accepted_samples,
                sample_rate_hz: 16_000,
                channels: 1,
            },
        })
    }

    fn check_size(samples: usize) -> Result<(), CaptureError> {
        if samples > MAX_PCM_SAMPLES {
            return Err(CaptureError::SpillRequired { samples });
        }
        Ok(())
    }

    pub fn file(path: PathBuf, coverage: SampleCoverage) -> Self {
        Self {
            payload: AudioPayload::File(path),
            coverage,
        }
    }

    pub fn payload(&self) -> &AudioPayload {
        &self.payload
    }

    pub fn coverage(&self) -> &SampleCoverage {
        &self.coverage
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_has_exact_coverage_and_shares_storage() {
        let capture = SealedCapture::pcm16k_mono(vec![i16::MIN, 0, i16::MAX], 2).unwrap();
        assert_eq!(
            *capture.coverage(),
            SampleCoverage {
                accepted_samples: 3,
                dropped_samples: 2,
                cutoff_sample: 3,
                sample_rate_hz: 16_000,
                channels: 1,
            }
        );
        let copy = capture.clone();
        let (AudioPayload::Pcm16kMono(a), AudioPayload::Pcm16kMono(b)) =
            (capture.payload(), copy.payload())
        else {
            panic!("expected PCM");
        };
        assert!(Arc::ptr_eq(a, b));
    }

    #[test]
    fn ceiling_is_inclusive_and_larger_captures_can_spill() {
        assert_eq!(MAX_PCM_SAMPLES * 2, 128 * 1024 * 1024);
        assert_eq!(SealedCapture::check_size(MAX_PCM_SAMPLES), Ok(()));
        let samples = MAX_PCM_SAMPLES + 1;
        assert_eq!(
            SealedCapture::check_size(samples),
            Err(CaptureError::SpillRequired { samples })
        );
        let coverage = SampleCoverage {
            accepted_samples: samples as u64,
            dropped_samples: 0,
            cutoff_sample: samples as u64,
            sample_rate_hz: 16_000,
            channels: 1,
        };
        let path = PathBuf::from("capture.wav");
        let capture = SealedCapture::file(path.clone(), coverage);
        assert!(matches!(capture.payload(), AudioPayload::File(p) if p == &path));
        assert_eq!(capture.coverage(), &coverage);
    }
}
