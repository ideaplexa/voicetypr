use std::io::{Read, Seek, SeekFrom};
use std::time::Instant;

use super::{Inputs, BUDGET, RATE, SILERO_CONTEXT};

pub(super) struct Loaded {
    pub(super) samples: Vec<f32>,
    pub(super) cut: usize,
    pub(super) silero_start: usize,
    pub(super) probabilities: Option<Vec<f32>>,
}

/// `score` returns Silero probabilities (`None` when the model cannot run) or an
/// error that ends the pass.
pub(super) fn load(
    inputs: &Inputs,
    reader: &mut (impl Read + Seek),
    started: Instant,
    score: impl FnOnce(&[f32]) -> Result<Option<Vec<f32>>, &'static str>,
) -> Result<Loaded, &'static str> {
    let capture = inputs.context.capture.ok_or("no_capture")?;
    let release = capture.samples_at_post_roll_start.ok_or("no_release")?;
    let channels = u64::from(capture.channels.max(1));
    if release > capture.sample_count || capture.sample_rate == 0 {
        return Err("misaligned");
    }
    reader.seek(SeekFrom::Start(0)).map_err(|_| "unavailable")?;
    let (spec, frames) = {
        let wav = hound::WavReader::new(&mut *reader).map_err(|_| "unavailable")?;
        (wav.spec(), u64::from(wav.duration()))
    };
    // The WAV and the capture counters see the same callbacks; a dropped chunk
    // fails the recording, so any difference means the cut cannot be placed.
    if frames != capture.sample_count / channels
        || spec.sample_rate != capture.sample_rate
        || u64::from(spec.channels) != channels
    {
        return Err("misaligned");
    }
    reader.seek(SeekFrom::Start(0)).map_err(|_| "unavailable")?;
    let samples = super::silero_vad::read_mono_16k(&mut *reader, BUDGET)?;
    let cut = ((u128::from(release / channels) * RATE as u128) / u128::from(capture.sample_rate))
        .min(samples.len() as u128) as usize;
    if started.elapsed() >= BUDGET {
        return Err("budget");
    }
    let gain = inputs
        .context
        .gain
        .filter(|g| g.is_finite() && *g > 0.0)
        .unwrap_or(1.0);
    let silero_start = cut.saturating_sub(SILERO_CONTEXT);
    let scored: Vec<f32> = samples[silero_start..]
        .iter()
        .map(|s| (s * gain).clamp(-1.0, 1.0))
        .collect();
    let probabilities = if scored.is_empty() {
        None
    } else {
        score(&scored)?
    };
    if started.elapsed() >= BUDGET {
        return Err("budget");
    }
    Ok(Loaded {
        samples,
        cut,
        silero_start,
        probabilities,
    })
}
