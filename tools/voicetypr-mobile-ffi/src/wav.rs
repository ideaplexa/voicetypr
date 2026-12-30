//! Minimal, zero-dependency RIFF/WAVE reader and 16 kHz mono resampler.
//!
//! Supports uncompressed PCM (8/16/24/32-bit integer) and 32-bit IEEE float,
//! skips metadata chunks (`LIST`, `JUNK`, `fact`, etc.), downmixes multi-channel
//! audio to mono, and linearly resamples to 16 kHz. Enforces strict bounds so
//! malformed inputs never allocate unbounded memory on mobile.

use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
/// Cap WAV file reads at 128 MiB (~67 minutes of 16 kHz 16-bit mono).
const MAX_WAV_BYTES: u64 = 128 * 1024 * 1024;
const MIN_SAMPLE_RATE: u32 = 8_000;
const MAX_SAMPLE_RATE: u32 = 192_000;
const MAX_CHANNELS: u16 = 8;

const FORMAT_PCM: u16 = 1;
const FORMAT_IEEE_FLOAT: u16 = 3;
const FORMAT_EXTENSIBLE: u16 = 0xFFFE;

#[derive(Debug)]
pub struct DecodedAudio {
    pub samples_16k: Vec<f32>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavError {
    ReadFailed,
    InvalidAudio,
}

pub fn read_wav_16k_mono(path: &Path) -> Result<DecodedAudio, WavError> {
    let meta = std::fs::metadata(path).map_err(|_| WavError::ReadFailed)?;
    if !meta.is_file() || meta.len() < 44 || meta.len() > MAX_WAV_BYTES {
        return Err(if !meta.is_file() {
            WavError::ReadFailed
        } else {
            WavError::InvalidAudio
        });
    }

    let mut file = File::open(path).map_err(|_| WavError::ReadFailed)?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.read_to_end(&mut bytes)
        .map_err(|_| WavError::ReadFailed)?;

    decode_wav_bytes_16k_mono(&bytes)
}

pub fn decode_wav_bytes_16k_mono(bytes: &[u8]) -> Result<DecodedAudio, WavError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(WavError::InvalidAudio);
    }

    let mut fmt_code: Option<u16> = None;
    let mut channels: u16 = 0;
    let mut sample_rate: u32 = 0;
    let mut bits_per_sample: u16 = 0;
    let mut data_slice: Option<&[u8]> = None;

    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;

        let available = bytes.len().saturating_sub(pos);
        let chunk_end = if chunk_id == b"data" {
            // Tolerate streaming/truncated WAV headers where data size is 0xFFFFFFFF or slightly over file end.
            pos + chunk_size.min(available)
        } else {
            if chunk_size > available {
                return Err(WavError::InvalidAudio);
            }
            pos + chunk_size
        };

        if chunk_id == b"fmt " {
            if chunk_end - pos < 16 {
                return Err(WavError::InvalidAudio);
            }
            let raw_fmt = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            channels = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]);
            sample_rate = u32::from_le_bytes([
                bytes[pos + 4],
                bytes[pos + 5],
                bytes[pos + 6],
                bytes[pos + 7],
            ]);
            bits_per_sample = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);

            let resolved_fmt = if raw_fmt == FORMAT_EXTENSIBLE {
                if chunk_end - pos < 40 {
                    return Err(WavError::InvalidAudio);
                }
                u16::from_le_bytes([bytes[pos + 24], bytes[pos + 25]])
            } else {
                raw_fmt
            };
            fmt_code = Some(resolved_fmt);
        } else if chunk_id == b"data" {
            data_slice = Some(&bytes[pos..chunk_end]);
            if fmt_code.is_some() {
                break;
            }
        }

        // RIFF chunks are word-aligned (padded to even byte boundary).
        pos = chunk_end.saturating_add(chunk_size & 1);
    }

    let fmt = fmt_code.ok_or(WavError::InvalidAudio)?;
    let data = data_slice.ok_or(WavError::InvalidAudio)?;
    if channels == 0
        || channels > MAX_CHANNELS
        || !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate)
    {
        return Err(WavError::InvalidAudio);
    }

    let bytes_per_sample = match (fmt, bits_per_sample) {
        (FORMAT_PCM, 8) => 1usize,
        (FORMAT_PCM, 16) => 2usize,
        (FORMAT_PCM, 24) => 3usize,
        (FORMAT_PCM, 32) => 4usize,
        (FORMAT_IEEE_FLOAT, 32) => 4usize,
        _ => return Err(WavError::InvalidAudio),
    };

    let ch = channels as usize;
    let frame_bytes = bytes_per_sample * ch;
    if frame_bytes == 0 {
        return Err(WavError::InvalidAudio);
    }
    let frame_count = data.len() / frame_bytes;
    let mut mono = Vec::with_capacity(frame_count);
    let inv_ch = 1.0f32 / (ch as f32);

    for frame in data[..frame_count * frame_bytes].chunks_exact(frame_bytes) {
        let mut sum = 0.0f32;
        for s in frame.chunks_exact(bytes_per_sample) {
            let sample = match (fmt, bits_per_sample) {
                (FORMAT_PCM, 8) => ((s[0] as f32) - 128.0) / 128.0,
                (FORMAT_PCM, 16) => i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
                (FORMAT_PCM, 24) => {
                    let raw = i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8;
                    raw as f32 / 8_388_608.0
                }
                (FORMAT_PCM, 32) => {
                    i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0
                }
                (FORMAT_IEEE_FLOAT, 32) => {
                    let v = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                    if v.is_finite() {
                        v.clamp(-1.0, 1.0)
                    } else {
                        0.0
                    }
                }
                _ => unreachable!(),
            };
            sum += sample;
        }
        mono.push((sum * inv_ch).clamp(-1.0, 1.0));
    }

    normalize_pcm_to_16k(&mono, sample_rate)
}

pub fn normalize_pcm_to_16k(samples: &[f32], sample_rate: u32) -> Result<DecodedAudio, WavError> {
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
        return Err(WavError::InvalidAudio);
    }
    let samples_16k = if sample_rate == TARGET_SAMPLE_RATE {
        samples
            .iter()
            .map(|&v| {
                if v.is_finite() {
                    v.clamp(-1.0, 1.0)
                } else {
                    0.0
                }
            })
            .collect()
    } else {
        resample_linear(samples, sample_rate, TARGET_SAMPLE_RATE)
    };
    let duration_ms = ((samples_16k.len() as u64).saturating_mul(1000)) / TARGET_SAMPLE_RATE as u64;
    Ok(DecodedAudio {
        samples_16k,
        duration_ms,
    })
}

fn resample_linear(input: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if input.is_empty() || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    let ratio = src_rate as f64 / dst_rate as f64;
    let out_len = ((input.len() as f64) / ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    let last = input.len() - 1;
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = (pos.floor() as usize).min(last);
        let frac = (pos - idx as f64) as f32;
        let a = sanitize(input[idx]);
        let b = sanitize(input[(idx + 1).min(last)]);
        out.push((a + (b - a) * frac).clamp(-1.0, 1.0));
    }
    out
}

#[inline]
fn sanitize(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}
