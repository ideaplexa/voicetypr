use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::audio::file_feed::FEED_RATE as PROBE_RATE;
use crate::audio::silence_detector::VOICE_RMS_THRESHOLD;

use super::failed;

pub(super) const CLIP_RATE: u32 = 16_000;

/// The clips this probe may transcribe, by SHA-256 of the file: FLEURS
/// (Google, CC-BY-4.0) en_us test, dataset revision
/// 70bb2e84b976b7e960aa89f1c648e09c59f894dd. The stop-stage-rows job in
/// native-ci.yml fetches them and checks these hashes.
pub(super) const CLIPS: [(&str, &str); 2] = [
    (
        "3f5da619b6c23ce9c2759ef51efc362969d2c88831f04784ac175158fde153a9",
        "fleurs-en-5s",
    ),
    (
        "6dc676eae80109d088233f838226d4164f76befd8aafc772e1a6cb9eaa0d31df",
        "fleurs-en-30s",
    ),
];

/// The clip's code, when the file is one of [`CLIPS`].
fn pinned_clip(bytes: &[u8]) -> Option<&'static str> {
    let hash = hex::encode(Sha256::digest(bytes));
    CLIPS
        .iter()
        .find(|(pinned, _)| *pinned == hash)
        .map(|(_, code)| *code)
}

pub(super) struct Clip {
    pub(super) code: &'static str,
    /// The checked file: everything after the check reads these bytes.
    pub(super) bytes: Vec<u8>,
    pub(super) samples: Vec<f32>,
    pub(super) speech_end: Duration,
}

impl Clip {
    pub(super) fn duration(&self) -> Duration {
        Duration::from_secs_f64(self.samples.len() as f64 / f64::from(CLIP_RATE))
    }
}

pub(super) fn read_clip(path: &Path) -> Result<Clip, String> {
    let bytes = std::fs::read(path).map_err(failed("clip read"))?;
    let code = pinned_clip(&bytes).ok_or("stop-probe only takes the pinned CI clips")?;
    let mut reader =
        hound::WavReader::new(std::io::Cursor::new(&bytes)).map_err(failed("clip read"))?;
    let spec = reader.spec();
    if spec.sample_rate != CLIP_RATE || spec.channels != 1 {
        return Err("the clip must be 16 kHz mono".into());
    }
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<Vec<_>, _>>(),
        hound::SampleFormat::Int => {
            let scale = (1u64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|sample| sample as f32 / scale))
                .collect()
        }
    }
    .map_err(failed("clip read"))?;
    let speech_end = speech_end(&samples).ok_or("the clip has no speech")?;
    Ok(Clip {
        code,
        bytes,
        samples,
        speech_end,
    })
}

/// The end of the last 20 ms window at or above the app's voice level.
pub(super) fn speech_end(samples: &[f32]) -> Option<Duration> {
    let window = CLIP_RATE as usize / 50;
    let last = samples.chunks(window).rposition(|chunk| {
        let power = chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32;
        power.sqrt() >= VOICE_RMS_THRESHOLD
    })?;
    let end = ((last + 1) * window).min(samples.len());
    Some(Duration::from_secs_f64(end as f64 / f64::from(CLIP_RATE)))
}

/// The clip as a 48 kHz device delivers it (linear interpolation).
pub(super) fn to_device_rate(samples: &[f32]) -> Vec<f32> {
    let factor = (PROBE_RATE / CLIP_RATE) as usize;
    let mut out = Vec::with_capacity(samples.len() * factor);
    for (i, &sample) in samples.iter().enumerate() {
        let next = samples.get(i + 1).copied().unwrap_or(sample);
        for step in 0..factor {
            out.push(sample + (next - sample) * step as f32 / factor as f32);
        }
    }
    out
}
