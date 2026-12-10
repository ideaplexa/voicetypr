//! Static encoder buckets and the padding contract handed to Core ML and the decoder.

pub const SAMPLE_RATE: usize = 16_000;
pub const HOP: usize = 160;
pub const MEL_BINS: usize = 128;
pub const WIDTH: usize = 1024;
pub const BUCKET_SECONDS: [usize; 4] = [4, 10, 15, 30];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bucket {
    pub seconds: usize,
    pub mel_frames: usize,
    pub encoder_frames: usize,
}

pub fn stage_lengths(mel_frames: usize) -> [usize; 4] {
    let mut out = [mel_frames; 4];
    for k in 1..4 {
        out[k] = out[k - 1].div_ceil(2);
    }
    out
}

impl Bucket {
    pub fn new(seconds: usize) -> Self {
        let mel_frames = seconds * SAMPLE_RATE / HOP + 1;
        Self {
            seconds,
            mel_frames,
            encoder_frames: stage_lengths(mel_frames)[3],
        }
    }

    pub fn function_name(&self) -> String {
        format!("enc_{}s", self.seconds)
    }
}

/// The smallest bucket that holds `valid_mel_frames` frames of the product frontend.
pub fn select(valid_mel_frames: usize) -> Option<Bucket> {
    BUCKET_SECONDS
        .iter()
        .map(|&s| Bucket::new(s))
        .find(|b| valid_mel_frames >= 1 && valid_mel_frames <= b.mel_frames)
}

/// One encoder call: zero-padded frame-major mel, the stage lengths the graph
/// masks with, and the exact valid encoder frames the decoder may read.
pub struct Padded {
    pub bucket: Bucket,
    pub mel: Vec<f32>,
    pub stage_lengths: [usize; 4],
    pub valid_encoder_frames: usize,
}

pub fn pad(features: &[f32], valid_mel_frames: usize) -> Option<Padded> {
    if features.len() != valid_mel_frames.checked_mul(MEL_BINS)? {
        return None;
    }
    let bucket = select(valid_mel_frames)?;
    let mut mel = vec![0.0f32; bucket.mel_frames * MEL_BINS];
    mel[..features.len()].copy_from_slice(features);
    let stage_lengths = stage_lengths(valid_mel_frames);
    Some(Padded {
        bucket,
        mel,
        stage_lengths,
        valid_encoder_frames: stage_lengths[3],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames_for_seconds(seconds: f64) -> usize {
        (seconds * SAMPLE_RATE as f64).round() as usize / HOP + 1
    }

    #[test]
    fn coreml_bucket_selection_and_padding_contract() {
        for (seconds, bucket) in [
            (3.2, 4),
            (7.8, 10),
            (12.1, 15),
            (4.0, 4),
            (4.01, 10),
            (29.9, 30),
        ] {
            let frames = frames_for_seconds(seconds);
            assert_eq!(select(frames).map(|b| b.seconds), Some(bucket), "{seconds}");
        }
        assert_eq!(select(frames_for_seconds(30.01)), None);
        assert_eq!(select(0), None);

        let valid = frames_for_seconds(7.8);
        let features: Vec<f32> = (0..valid * MEL_BINS).map(|i| 1.0 + i as f32).collect();
        let padded = pad(&features, valid).unwrap();
        assert_eq!(padded.bucket, Bucket::new(10));
        assert_eq!(padded.mel.len(), 1001 * MEL_BINS);
        assert_eq!(&padded.mel[..features.len()], &features[..]);
        assert!(padded.mel[features.len()..].iter().all(|&x| x == 0.0));
        assert_eq!(padded.stage_lengths, [781, 391, 196, 98]);
        assert_eq!(padded.valid_encoder_frames, valid.div_ceil(8));
        assert!(padded.valid_encoder_frames < padded.bucket.encoder_frames);
        assert!(pad(&features[1..], valid).is_none());
    }

    #[test]
    fn bucket_shapes_match_export() {
        let shapes: Vec<_> = BUCKET_SECONDS
            .iter()
            .map(|&s| {
                let b = Bucket::new(s);
                (b.mel_frames, b.encoder_frames)
            })
            .collect();
        assert_eq!(shapes, [(401, 51), (1001, 126), (1501, 188), (3001, 376)]);
    }
}
