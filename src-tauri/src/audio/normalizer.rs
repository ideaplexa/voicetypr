#![allow(dead_code)]

use crate::audio::resampler::resample_to_16khz;
use crate::utils::stop_stages::{self, Mark};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

tokio::task_local! {
    /// Scoped to one recognition future, including back-to-back takes.
    pub(crate) static TAKE_LOW_SPEECH: bool;
}

const TARGET_RATE: u32 = 16_000;
const TARGET_CHANNELS: u16 = 1;
const TARGET_BITS: u16 = 16;
const TARGET_PEAK: f32 = 0.8; // ~ -1.9 dBFS
const STANDARD_MAX_GAIN: f32 = 10.0;
const SPEECH_MAX_GAIN: f32 = 32.0;
const SPEECH_RMS_FLOOR: f32 = crate::audio::silence_detector::VOICE_RMS_THRESHOLD;
const SILENCE_RMS_THRESHOLD: f32 = 1e-4; // ~ -80 dBFS
const TRIM_WINDOW_SAMPLES: usize = TARGET_RATE as usize / 50; // 20ms @16k = 320
const REQUIRED_VOICE_WINDOWS: usize = 15; // 300ms sustained voice
const TRAILING_SILENCE_RMS_THRESHOLD: f32 =
    crate::audio::silence_detector::VOICE_RMS_THRESHOLD * 0.25; // 0.00125
const MIN_TRAILING_SILENCE_TO_TRIM_WINDOWS: usize = 35; // 700ms
const RETAIN_TRAILING_CONTEXT_WINDOWS: usize = 15; // keep 300ms after last speech
const MIN_RETAINED_SAMPLES_AFTER_TRIM: usize = TARGET_RATE as usize / 2; // 0.5s floor
/// The dither is seeded by the first second of the output signal at most, so the
/// same audio always gives the same bytes, and a cut of a take whose first
/// output second is unchanged draws the same dither for every shared sample.
const DITHER_SEED_SECONDS: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NormalizationMetrics {
    pub pre_gain_peak: f32,
    pub speech_like_modulation: bool,
    pub applied_gain: f32,
    pub input_duration_ms: u64,
    pub output_duration_ms: u64,
    pub trimmed_duration_ms: u64,
}

#[derive(Debug)]
pub struct NormalizedAudio {
    pub low_speech_probability: bool,
    pub path: PathBuf,
    pub metrics: NormalizationMetrics,
    pub pcm: Option<voicetypr_speech::SealedCapture>,
}

fn duration_ms(sample_count: usize) -> u64 {
    (sample_count as u64)
        .saturating_mul(1000)
        .checked_div(u64::from(TARGET_RATE))
        .unwrap_or(0)
}

/// Reads the samples as f32 in [-1, 1]. 16-bit PCM (our recorder's output) is
/// read as one block and converted in a single pass instead of sample by sample.
fn read_samples_f32<R: Read>(mut reader: WavReader<R>) -> Result<Vec<f32>, String> {
    let scale = i16::MAX as f32;
    let spec = reader.spec();
    if spec.sample_format != SampleFormat::Int || spec.bits_per_sample != 16 {
        return reader
            .samples::<i16>()
            .map(|sample| sample.map(|s| s as f32 / scale))
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string());
    }
    let expected = u64::from(reader.len()) * 2;
    let mut bytes = Vec::with_capacity((expected as usize).min(64 * 1024 * 1024));
    reader
        .into_inner()
        .take(expected)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if (bytes.len() as u64) < expected {
        return Err("data chunk is shorter than its header".to_string());
    }
    Ok(bytes
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / scale)
        .collect())
}

/// Normalize any WAV (our recorder output) to the local engine contract:
/// WAV PCM S16LE, mono, 16 kHz, peak-normalized with speech-gated quiet-clip gain and light dither.
pub fn normalize_to_whisper_wav(input_wav: &Path, out_dir: &Path) -> Result<PathBuf, String> {
    normalize_to_whisper_wav_with_metrics(input_wav, out_dir).map(|audio| audio.path)
}

/// Normalize audio and return evidence already computed while preparing the
/// engine input. Metric collection adds no separate full-buffer traversal.
pub fn normalize_to_whisper_wav_with_metrics(
    input_wav: &Path,
    out_dir: &Path,
) -> Result<NormalizedAudio, String> {
    normalize_for_local_engine(input_wav, out_dir, false, false)
}

/// Retain the exact dithered samples only for in-process Whisper. The WAV is
/// still the durable recording for History, the sidecar and retries.
pub(crate) fn normalize_for_local_engine(
    input_wav: &Path,
    out_dir: &Path,
    retain_pcm: bool,
    tdt: bool,
) -> Result<NormalizedAudio, String> {
    if !input_wav.exists() {
        return Err("Input WAV does not exist".to_string());
    }

    fs::create_dir_all(out_dir).map_err(|e| format!("Failed to create out_dir: {}", e))?;

    let resampled = read_pre_gain_pcm(input_wav)?;
    stop_stages::mark(Mark::NormalizeRead);
    let (pcm_i16, metrics, low_speech_probability) =
        normalize_with_evidence(resampled, |samples| {
            tdt && super::silero_vad::low_speech_probability(samples) == Some(true)
        });

    // Write final WAV
    let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
    let out_path = out_dir.join(format!("normalized_{}.wav", ts));
    let out_spec = WavSpec {
        channels: TARGET_CHANNELS,
        sample_rate: TARGET_RATE,
        bits_per_sample: TARGET_BITS,
        sample_format: SampleFormat::Int,
    };
    let mut writer =
        WavWriter::create(&out_path, out_spec).map_err(|e| format!("WAV create failed: {}", e))?;
    if !pcm_i16.is_empty() {
        let len = u32::try_from(pcm_i16.len())
            .map_err(|_| "WAV write failed: sample count exceeds u32".to_string())?;
        let mut sample_writer = writer.get_i16_writer(len);
        for &s in &pcm_i16 {
            sample_writer.write_sample(s);
        }
        sample_writer
            .flush()
            .map_err(|e| format!("WAV write failed: {}", e))?;
    }
    writer
        .finalize()
        .map_err(|e| format!("WAV finalize failed: {}", e))?;

    Ok(NormalizedAudio {
        low_speech_probability,
        path: out_path,
        metrics,
        pcm: if retain_pcm {
            voicetypr_speech::SealedCapture::pcm16k_mono(pcm_i16, 0).ok()
        } else {
            None
        },
    })
}

/// The engine input for 16 kHz mono pre-gain samples, in memory: speech-gated
/// peak gain, trailing-silence trim and seeded TPDF dither to i16.
pub(crate) fn normalize_samples(resampled: Vec<f32>) -> (Vec<i16>, NormalizationMetrics) {
    let (pcm, metrics, _) = normalize_with_evidence(resampled, |_| false);
    (pcm, metrics)
}

fn normalize_with_evidence(
    mut resampled: Vec<f32>,
    probe: impl FnOnce(&[f32]) -> bool,
) -> (Vec<i16>, NormalizationMetrics, bool) {
    // Peak-normalize to TARGET_PEAK with the historical 10x safety cap. Only unlock
    // the larger quiet-speech cap when the clip is modulated like real speech
    // (voiced energy and genuine near-silent gaps). The TDT probe below
    // can further limit the gain for steady noise.
    let peak = resampled.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    let speech_like = has_speech_like_modulation(&resampled);
    let input_duration_ms = duration_ms(resampled.len());
    let gain = peak_normalization_gain(peak, speech_like);
    // Never spend a VAD pass on modulated speech or on unboosted audio.
    let low = !speech_like && gain > 1.0 && probe(&resampled);
    let gain = if low { 1.0 } else { gain };
    if (gain - 1.0).abs() > 1e-3 {
        for x in &mut resampled {
            *x = (*x * gain).clamp(-1.0, 1.0);
        }
    }
    stop_stages::mark(Mark::NormalizeGain);

    // A missed whisper must still reach recognition in full.
    let trimmed = if low {
        &resampled[..]
    } else {
        trim_trailing_silence_for_whisper(&resampled)
    };
    stop_stages::mark(Mark::NormalizeTrim);
    let output_duration_ms = duration_ms(trimmed.len());
    let metrics = NormalizationMetrics {
        pre_gain_peak: peak,
        speech_like_modulation: speech_like,
        applied_gain: gain,
        input_duration_ms,
        output_duration_ms,
        trimmed_duration_ms: input_duration_ms.saturating_sub(output_duration_ms),
    };

    // Quantize to i16 with TPDF dither
    let seed = dither_seed(trimmed);
    let mut pcm_i16 = Vec::with_capacity(trimmed.len());
    for (index, &x) in trimmed.iter().enumerate() {
        let dither = tpdf_dither(seed, index as u64);
        let y = (x * i16::MAX as f32 + dither).clamp(i16::MIN as f32, i16::MAX as f32);
        pcm_i16.push(y as i16);
    }

    (pcm_i16, metrics, low)
}

pub(crate) fn read_pre_gain_pcm(input_wav: &Path) -> Result<Vec<f32>, String> {
    let reader = WavReader::open(input_wav).map_err(|e| format!("Failed to open WAV: {}", e))?;
    let spec = reader.spec();
    if spec.sample_format != SampleFormat::Int || spec.bits_per_sample != 16 {
        log::warn!(
            "Normalizer expected 16-bit PCM. Got {:?} {}-bit; proceeding best-effort.",
            spec.sample_format,
            spec.bits_per_sample
        );
    }
    let channels = spec.channels.max(1);
    let sample_rate = spec.sample_rate.max(1);
    let samples = read_samples_f32(reader).map_err(|e| format!("Failed to read samples: {}", e))?;
    if samples.is_empty() {
        return Err("WAV contains no samples".to_string());
    }
    let mono = if channels == 1 {
        samples
    } else {
        downmix_equal_power_ignore_silent(&samples, usize::from(channels))
    };
    if sample_rate != TARGET_RATE {
        resample_to_16khz(&mono, sample_rate)
    } else {
        Ok(mono)
    }
}

pub(crate) fn whisper_gain(samples: &[f32]) -> f32 {
    let peak = samples.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
    peak_normalization_gain(peak, has_speech_like_modulation(samples))
}

pub(crate) fn peak_normalization_gain(peak: f32, speech_like: bool) -> f32 {
    if peak <= 0.0 {
        return 1.0;
    }

    let max_gain = if speech_like {
        SPEECH_MAX_GAIN
    } else {
        STANDARD_MAX_GAIN
    };

    (TARGET_PEAK / peak).min(max_gain)
}

fn trim_trailing_silence_for_whisper(samples: &[f32]) -> &[f32] {
    if samples.len() <= MIN_RETAINED_SAMPLES_AFTER_TRIM {
        return samples;
    }

    let window_rms = collect_window_rms(samples);
    if !has_sustained_voice_windows(&window_rms) {
        return samples;
    }

    let silent_tail = trailing_silence_windows(&window_rms);
    if silent_tail < MIN_TRAILING_SILENCE_TO_TRIM_WINDOWS {
        return samples;
    }

    let total_windows = window_rms.len();
    let silent_tail_start = total_windows.saturating_sub(silent_tail);
    let cut_window = (silent_tail_start + RETAIN_TRAILING_CONTEXT_WINDOWS).min(total_windows);
    let cut_samples = (cut_window * TRIM_WINDOW_SAMPLES).min(samples.len());
    if cut_samples < MIN_RETAINED_SAMPLES_AFTER_TRIM {
        return samples;
    }

    let removed_samples = samples.len().saturating_sub(cut_samples);
    let kept_ms = cut_samples as f32 / TARGET_RATE as f32 * 1000.0;
    let removed_ms = removed_samples as f32 / TARGET_RATE as f32 * 1000.0;
    log::info!(
        "Trimmed trailing digital silence for Whisper: kept {:.0}ms, removed {:.0}ms",
        kept_ms,
        removed_ms
    );

    &samples[..cut_samples]
}

fn collect_window_rms(samples: &[f32]) -> Vec<f32> {
    samples
        .chunks(TRIM_WINDOW_SAMPLES)
        .filter(|window| !window.is_empty())
        .map(|window| {
            let sum_sq: f32 = window.iter().map(|&x| x * x).sum();
            (sum_sq / window.len() as f32).sqrt()
        })
        .collect()
}

fn has_sustained_voice_windows(window_rms: &[f32]) -> bool {
    let voice_threshold = crate::audio::silence_detector::VOICE_RMS_THRESHOLD;
    let mut run = 0usize;
    for &rms in window_rms {
        if rms >= voice_threshold {
            run += 1;
            if run >= REQUIRED_VOICE_WINDOWS {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

fn trailing_silence_windows(window_rms: &[f32]) -> usize {
    window_rms
        .iter()
        .rev()
        .take_while(|&&rms| rms <= TRAILING_SILENCE_RMS_THRESHOLD)
        .count()
}

fn has_speech_like_modulation(samples: &[f32]) -> bool {
    const WINDOW_SAMPLES: usize = TARGET_RATE as usize / 50; // 20 ms at 16 kHz.
    const REQUIRED_VOICED_WINDOWS: usize = 15; // >= 300 ms of voiced energy.
    const MODULATION_RATIO: f32 = 4.0; // ~12 dB loud-vs-quiet envelope swing of speech.

    let mut window_rms: Vec<f32> = samples
        .chunks(WINDOW_SAMPLES)
        .filter(|window| !window.is_empty())
        .map(|window| {
            let sumsq: f32 = window.iter().map(|sample| sample * sample).sum();
            (sumsq / window.len() as f32).sqrt()
        })
        .collect();
    if window_rms.len() < REQUIRED_VOICED_WINDOWS {
        return false;
    }

    // Enough genuine voiced energy to be worth boosting.
    let voiced = window_rms
        .iter()
        .filter(|&&rms| rms >= SPEECH_RMS_FLOOR)
        .count();
    if voiced < REQUIRED_VOICED_WINDOWS {
        return false;
    }

    // Per-clip dynamic range: speech swings between loud (vowels) and quiet
    // (pauses / the clip's own noise floor); steady noise and pure tones have a
    // flat envelope. Comparing the clip's 90th- vs 10th-percentile window energy
    // keeps the boost alive on real (slightly noisy) mics while rejecting steady
    // signals regardless of their absolute level.
    window_rms.sort_by(f32::total_cmp);
    let floor = window_rms[window_rms.len() / 10].max(SILENCE_RMS_THRESHOLD);
    let loud = window_rms[window_rms.len() * 9 / 10];
    loud >= floor * MODULATION_RATIO
}

fn downmix_equal_power_ignore_silent(input: &[f32], channels: usize) -> Vec<f32> {
    if channels == 0 {
        return vec![];
    }
    let frames = input.len() / channels;
    if frames == 0 {
        return vec![];
    }

    // RMS per channel
    let mut sumsq = vec![0.0f32; channels];
    for frame in 0..frames {
        let base = frame * channels;
        for ch in 0..channels {
            let s = input[base + ch];
            sumsq[ch] += s * s;
        }
    }
    let rms: Vec<f32> = sumsq.iter().map(|&s| (s / frames as f32).sqrt()).collect();
    let mut active: Vec<usize> = rms
        .iter()
        .enumerate()
        .filter(|(_, &e)| e > SILENCE_RMS_THRESHOLD)
        .map(|(i, _)| i)
        .collect();
    if active.is_empty() {
        // If all channels are silent by threshold, use all channels to avoid empty output
        active = (0..channels).collect();
    }

    let gain = (1.0f32 / (active.len() as f32)).sqrt();

    let mut out = Vec::with_capacity(frames);
    for frame in 0..frames {
        let base = frame * channels;
        let mut sum = 0.0f32;
        for &ch in &active {
            sum += input[base + ch];
        }
        out.push((sum * gain).clamp(-1.0, 1.0));
    }
    out
}

/// A seed taken from the take's own first second of 16 kHz output samples,
/// never from time or an RNG, so a final is repeatable for the same audio.
pub(super) fn dither_seed(samples: &[f32]) -> u64 {
    let seed_len = (TARGET_RATE as usize * DITHER_SEED_SECONDS).min(samples.len());
    samples[..seed_len]
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |hash: u64, sample| {
            (hash ^ u64::from(sample.to_bits())).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

/// TPDF dither for output sample `index`: two independent uniform(-0.5, 0.5)
/// LSBs, the same distribution as before, drawn from a counter-based generator
/// (SplitMix64) so sample `index` gets the same value whatever the take's length.
pub(super) fn tpdf_dither(seed: u64, index: u64) -> f32 {
    const UNIT: f32 = 1.0 / (1u32 << 24) as f32;
    let mut z = seed.wrapping_add(index.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    let first = (z >> 40) as f32 * UNIT;
    let second = ((z >> 16) & 0x00ff_ffff) as f32 * UNIT;
    (first - 0.5) + (second - 0.5)
}

#[cfg(test)]
mod evidence_tests {
    use super::*;

    #[test]
    fn low_probability_noise_keeps_its_level_and_all_samples() {
        let mut seed = 41_u32;
        let mut random = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed as i32 as f32 / i32::MAX as f32) * 0.012
        };
        let mut octaves = [0.0; 12];
        let mut signals = [vec![], vec![], vec![]];
        for i in 1_u32..=48_000 {
            let white = random();
            // Voss-McCartney pink noise, with one octave updated per sample.
            if let Some(band) = octaves.get_mut(i.trailing_zeros() as usize) {
                *band = random();
            }
            let pink = (white + octaves.iter().sum::<f32>()) / 13.;
            signals[0].push(white);
            signals[1].push(pink);
            signals[2].push((i as f32 * 0.02356).sin() * 0.004 + pink);
        }
        for noise in signals {
            assert_eq!(whisper_gain(&noise), 10.);
            let (pcm, metrics, low) = normalize_with_evidence(noise.clone(), |_| true);
            assert!(low);
            assert_eq!(metrics.applied_gain, 1.);
            assert_eq!(pcm.len(), noise.len());
            assert!(pcm
                .iter()
                .zip(noise)
                .all(|(&sample, x)| (sample as f32 - x * 32767.).abs() < 2.));
        }
    }

    #[test]
    fn quiet_modulated_speech_and_unboosted_audio_bypass_the_probe() {
        let samples: Vec<_> = (0..48_000)
            .map(|i| {
                let level = if i < 12_000 { 0.012 } else { 0.0007 };
                level * (i as f32 * 0.055).sin()
            })
            .collect();
        let (pcm, metrics, low) = normalize_with_evidence(samples.clone(), |_| panic!("speech"));
        assert!(!low && metrics.speech_like_modulation && metrics.applied_gain > 1.);
        assert_eq!((pcm, metrics), normalize_samples(samples));
        for peak in [0., 0.8, 1.] {
            let (_, _, low) = normalize_with_evidence(vec![peak; 16000], |_| panic!("no boost"));
            assert!(!low);
        }
    }

    #[test]
    fn even_a_vad_miss_preserves_the_full_quiet_tail() {
        let samples: Vec<_> = (0..48_000)
            .map(|i| 0.0007 * (i as f32 * 0.055).sin())
            .collect();
        let (pcm, metrics, low) = normalize_with_evidence(samples.clone(), |_| true);
        assert!(low);
        assert_eq!(metrics.trimmed_duration_ms, 0);
        assert_eq!(pcm.len(), samples.len());
        assert!(pcm[47_000..].iter().any(|s| s.abs() > 15));
        let (pcm, metrics, _) = normalize_with_evidence(samples.clone(), |_| false);
        assert_eq!((pcm, metrics), normalize_samples(samples));
    }
}
