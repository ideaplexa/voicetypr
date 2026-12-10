//! Overlap at release: when the user lets go, decode canon([0, C)) with the
//! stock final while the post-roll is still recording. The normal owner
//! consumes the result once, and only when the post-roll held no speech.
use super::*;
use crate::audio::{normalizer::normalize_samples, silero_vad};
use crate::whisper::transcriber::MIN_AUDIO_SAMPLES;

const RATE: usize = 16_000;
/// Longest take the overlap keeps in memory (16 kHz f32, about 38 MiB).
pub(super) const MAX_SAMPLES: usize = 10 * 60 * RATE;
/// 20 ms level windows.
const LEVEL_WINDOW: usize = 320;
const SILERO_WINDOW: usize = 512;
/// 24 dB below the take's loudest level window.
const SPEECH_BELOW_PEAK: f32 = 0.063_095_73;
const DIGITAL_SILENCE_RMS: f32 = 1e-4;
const SILERO_SPEECH: f32 = 0.5;
/// Audio before the cut scored with the tail, so its windows have causal context.
const SILERO_CONTEXT: usize = 2 * RATE;
/// How long a discard waits for the worker to give back its engine turn and lease.
pub(super) const RELEASE_WAIT: Duration = Duration::from_secs(1);

/// The tap's pre-gain 16 kHz samples [0, cut), by hash.
pub(super) struct Prefix {
    cut: usize,
    digest: [u8; 32],
}

impl Pcm {
    /// The overlap never recycles, so the buffer holds every sample from 0.
    fn prefix(&self, cut: usize) -> Option<(&[f32], Prefix)> {
        let samples = self.buffer.get(..cut).filter(|_| self.base == 0)?;
        Some((
            samples,
            Prefix {
                cut,
                digest: digest(samples),
            },
        ))
    }
}

impl Prefix {
    pub(super) fn matches(&self, wav: &[f32]) -> bool {
        wav.get(..self.cut)
            .is_some_and(|prefix| digest(prefix) == self.digest)
    }
}

fn digest(samples: &[f32]) -> [u8; 32] {
    let mut hash = Sha256::new();
    update_hash(&mut hash, samples);
    hash.finalize().into()
}

/// C, the frames the tap had delivered at the release mark, in 16 kHz samples.
pub(super) fn release_cut(signals: &Signals) -> Option<usize> {
    let frames = *signals.release.get()?;
    let rate = u64::from(signals.rate.load(Ordering::Acquire));
    (rate != 0).then(|| (frames as u64 * RATE as u64 / rate) as usize)
}

impl Worker {
    pub(super) fn overlap(
        &self,
        rx: mpsc::Receiver<Vec<i16>>,
        signals: &Signals,
        stopped: impl Fn() -> bool + Clone + Send + 'static,
    ) -> Result<Output, Reason> {
        let cancelled = || stopped() || signals.dropped.load(Ordering::Acquire);
        let mut pcm = Pcm::new(self.rate)?;
        let cut = loop {
            if let Some(cut) = release_cut(signals) {
                break cut;
            }
            if pcm.eof {
                return Err(Reason::NoEarly);
            }
            if pcm.total >= MAX_SAMPLES {
                return Err(Reason::Long);
            }
            pcm.fill(&rx, signals, pcm.total + 1, &cancelled)?;
        };
        if cut > MAX_SAMPLES {
            return Err(Reason::Long);
        }
        pcm.fill(&rx, signals, cut, &cancelled)?;
        drop(rx);
        let (samples, prefix) = pcm.prefix(cut).ok_or(Reason::Mismatch)?;
        let _ = signals.prefix.set(prefix);
        if cut < MIN_AUDIO_SAMPLES {
            return Err(Reason::Short);
        }
        let (canon, _) = normalize_samples(samples.to_vec());
        drop(pcm);
        let _exit = vad_shadow::admit_native().ok_or(Reason::Cancelled)?;
        let model = self.model.upgrade().ok_or(Reason::NoModel)?;
        speculate(&model, &canon, self.language, &self.prompt, cut, stopped)
    }
}

/// The stock final's decode of `canon` on a dictation engine turn and the
/// final's model lease. The abort callback polls `stopped`.
pub(super) fn speculate(
    model: &Transcriber,
    canon: &[i16],
    language: &'static str,
    prompt: &str,
    cut: usize,
    stopped: impl Fn() -> bool + Clone + Send + 'static,
) -> Result<Output, Reason> {
    let started = Instant::now();
    let _turn = final_turn(&stopped)?;
    let output = model
        .transcribe_canon(canon, Some(language), Some(prompt), stopped.clone())
        .map_err(|_| {
            if stopped() {
                Reason::Cancelled
            } else {
                Reason::Native
            }
        })?;
    if stopped() {
        return Err(Reason::Cancelled);
    }
    if output.raw_text.is_empty() {
        return Err(Reason::Native);
    }
    let cs = |ms: Option<u64>| ms.and_then(|ms| i64::try_from(ms / 10).ok()).unwrap_or(-1);
    Ok(Output {
        pieces: output
            .segments
            .into_iter()
            .map(|s| native::Segment(s.text, cs(s.start_ms), cs(s.end_ms)))
            .collect(),
        samples: canon.len(),
        tail: started.elapsed(),
        cut: Some(cut),
    })
}

fn final_turn(
    cancelled: &impl Fn() -> bool,
) -> Result<crate::transcription::engine_priority::EngineTurn<'static>, Reason> {
    if cancelled() {
        return Err(Reason::Cancelled);
    }
    let turn = tauri::async_runtime::block_on(ENGINE.acquire(EngineUse::Dictation, cancelled))
        .ok_or(Reason::Cancelled)?;
    if cancelled() {
        return Err(Reason::Cancelled);
    }
    Ok(turn)
}

/// What the consume checks read once the stop has returned.
pub(super) struct Checks<S> {
    pub(super) raw: PathBuf,
    pub(super) post_roll_speech: Option<bool>,
    pub(super) silero: S,
}

pub(super) fn silero(samples: &[f32]) -> Result<Vec<f32>, &'static str> {
    let _exit = vad_shadow::admit_native().ok_or("stopping")?;
    silero_vad::speech_probabilities(samples)
}

/// The tail rule over [cut, end): a 20 ms level window is quiet only when it is
/// at least 24 dB below the take's loudest and below 0.003 RMS, every Silero
/// window is under 0.5, and the recorder heard no post-roll speech.
pub(super) fn tail(
    wav: &[f32],
    cut: usize,
    recorder: Option<bool>,
    silero: impl FnOnce(&[f32]) -> Result<Vec<f32>, &'static str>,
) -> Result<(), Reason> {
    let end = wav.len();
    let cut = cut.min(end);
    let rms: Vec<f32> = wav
        .chunks(LEVEL_WINDOW)
        .map(|w| (w.iter().map(|s| s * s).sum::<f32>() / w.len() as f32).sqrt())
        .collect();
    let peak = rms.iter().copied().fold(0.0_f32, f32::max);
    let threshold = (peak * SPEECH_BELOW_PEAK).clamp(
        DIGITAL_SILENCE_RMS,
        crate::audio::speech_evidence::NO_SPEECH_WINDOW_RMS_FLOOR,
    );
    let level = rms
        .iter()
        .enumerate()
        .any(|(i, &r)| r >= threshold && (i + 1) * LEVEL_WINDOW > cut);
    if level || recorder == Some(true) {
        return Err(Reason::TailSpeech);
    }
    let from = cut.saturating_sub(SILERO_CONTEXT);
    let Ok(probabilities) = silero(&wav[from..]) else {
        return Err(Reason::TailUnknown);
    };
    if probabilities.len() != (end - from).div_ceil(SILERO_WINDOW) {
        return Err(Reason::TailUnknown);
    }
    let speech = probabilities
        .iter()
        .enumerate()
        .any(|(i, &p)| p >= SILERO_SPEECH && from + (i + 1) * SILERO_WINDOW > cut);
    if speech {
        Err(Reason::TailSpeech)
    } else if recorder.is_none() {
        Err(Reason::TailUnknown)
    } else {
        Ok(())
    }
}

/// The overlap's consume, in order: key, cancel or stale, tap prefix against
/// the raw WAV, tail rule, then the bounded wait. Any failure discards the
/// speculation and waits for its worker before the normal final runs.
pub(super) async fn settle<S>(
    pending: &mut Pending,
    matching: bool,
    stopped: impl Fn() -> Option<Reason>,
    checks: Checks<S>,
    budget: Duration,
) -> Result<Output, Reason>
where
    S: FnOnce(&[f32]) -> Result<Vec<f32>, &'static str> + Send + 'static,
{
    let result = consume(pending, matching, &stopped, checks, budget).await;
    if result.is_err() {
        discard(pending).await;
    }
    result
}

async fn consume<S>(
    pending: &mut Pending,
    matching: bool,
    stopped: &impl Fn() -> Option<Reason>,
    checks: Checks<S>,
    budget: Duration,
) -> Result<Output, Reason>
where
    S: FnOnce(&[f32]) -> Result<Vec<f32>, &'static str> + Send + 'static,
{
    if !matching {
        return Err(Reason::Mismatch);
    }
    if let Some(reason) = stopped() {
        return Err(reason);
    }
    let cut = release_cut(&pending.stop).ok_or(Reason::NoEarly)?;
    let signals = pending.stop.clone();
    let (verdict, unchecked) = tokio::task::spawn_blocking(move || {
        let Ok(wav) = read_pre_gain_pcm(&checks.raw) else {
            return (Err(Reason::Mismatch), None);
        };
        let prefix = signals.prefix.get().map(|prefix| prefix.matches(&wav));
        if prefix == Some(false) {
            return (Err(Reason::Mismatch), None);
        }
        let verdict = tail(&wav, cut, checks.post_roll_speech, checks.silero);
        (verdict, prefix.is_none().then_some(wav))
    })
    .await
    .map_err(|_| Reason::Native)?;
    verdict?;
    let mut receiver = pending.result.take().ok_or(Reason::Native)?;
    let output = match tokio::time::timeout(budget, &mut receiver).await {
        Ok(received) => received.map_err(|_| Reason::Native)??,
        Err(_) => {
            pending.result = Some(receiver);
            return Err(Reason::Timeout);
        }
    };
    if let Some(wav) = unchecked {
        let prefix = pending.stop.prefix.get();
        if !prefix.is_some_and(|prefix| prefix.matches(&wav)) {
            return Err(Reason::Mismatch);
        }
    }
    if let Some(reason) = stopped() {
        return Err(reason);
    }
    if output.cut != Some(cut) {
        return Err(Reason::Mismatch);
    }
    Ok(output)
}

/// Aborts the worker and waits, bounded, until it has returned: its engine
/// turn, model lease and native admission are gone before the final starts.
async fn discard(pending: &mut Pending) {
    pending.stop.abort.store(true, Ordering::Release);
    if let Some(receiver) = pending.result.as_mut() {
        let _ = tokio::time::timeout(RELEASE_WAIT, receiver).await;
    }
    pending.result = None;
}

#[cfg(test)]
mod tests;
