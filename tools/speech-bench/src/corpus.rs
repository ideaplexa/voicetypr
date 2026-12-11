//! Pinned real-speech corpus: router manifest, references and mono F32 WAV.
//!
//! Formats match the VOIC-41 router: one JSON object per line with
//! `runtime_id`, `clip_id`, `language`, `file` (relative), `samples` and
//! `pcm_sha256` over `pcm-f32le-16000-mono-v1\0` followed by the samples.

use crate::failure::{Result, AUDIO, MANIFEST, PCM_HASH, REFERENCES};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

pub const SAMPLE_RATE: u32 = 16_000;
const MAX_LIST_BYTES: u64 = 16 << 20;
const MAX_LINE_BYTES: usize = 64 << 10;
const MAX_CLIPS: usize = 10_000;
const MAX_CLIP_SAMPLES: u32 = SAMPLE_RATE * 600;
const PCM_DOMAIN: &[u8] = b"pcm-f32le-16000-mono-v1\0";

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn file_sha256(path: &Path) -> std::io::Result<(u64, String)> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut block = vec![0; 1 << 20];
    let mut length = 0u64;
    loop {
        let n = file.read(&mut block)?;
        if n == 0 {
            return Ok((length, hex(&hasher.finalize())));
        }
        length += n as u64;
        hasher.update(&block[..n]);
    }
}

/// Reads a whole small file only if it hashes to `expected`.
pub fn pinned_bytes(
    path: &Path,
    expected: &str,
    failure: crate::failure::Failure,
) -> Result<Vec<u8>> {
    let file = File::open(path).map_err(|_| failure)?;
    let mut bytes = Vec::new();
    file.take(MAX_LIST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| failure)?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_LIST_BYTES || hex(&sha256(&bytes)) != expected {
        return Err(failure);
    }
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(untagged)]
#[allow(dead_code)]
enum ClipId {
    Text(String),
    Number(u64),
}

#[derive(Deserialize)]
struct ManifestRow {
    runtime_id: u32,
    clip_id: ClipId,
    language: String,
    file: PathBuf,
    samples: u32,
    pcm_sha256: String,
    wav_sha256: Option<String>,
}

#[derive(Deserialize)]
struct ReferenceRow {
    id: u32,
    lang: String,
    reference: String,
    file: Option<PathBuf>,
    wav_sha256: Option<String>,
}

pub struct Clip {
    pub runtime_id: u32,
    pub language: String,
    pub samples: Vec<f32>,
    pub reference_words: Vec<String>,
}

pub struct Corpus {
    pub clips: Vec<Clip>,
    pub manifest_sha256: String,
    pub references_sha256: String,
}

impl Corpus {
    pub fn words(&self) -> usize {
        self.clips.iter().map(|c| c.reference_words.len()).sum()
    }

    pub fn audio_seconds(&self) -> f64 {
        self.clips
            .iter()
            .map(|c| c.samples.len() as f64)
            .sum::<f64>()
            / f64::from(SAMPLE_RATE)
    }
}

fn lines(bytes: &[u8], failure: crate::failure::Failure) -> Result<Vec<&str>> {
    let text = std::str::from_utf8(bytes).map_err(|_| failure)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rows: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if rows.is_empty() || rows.len() > MAX_CLIPS || rows.iter().any(|l| l.len() > MAX_LINE_BYTES) {
        return Err(failure);
    }
    Ok(rows)
}

fn is_sha(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Loads every clip once, checking each PCM digest, and pairs it with its reference.
pub fn load(
    manifest: &Path,
    manifest_sha256: &str,
    references: &Path,
    references_sha256: &str,
) -> Result<Corpus> {
    let manifest_bytes = pinned_bytes(manifest, manifest_sha256, MANIFEST)?;
    let reference_bytes = pinned_bytes(references, references_sha256, REFERENCES)?;
    let mut refs = BTreeMap::new();
    for line in lines(&reference_bytes, REFERENCES)? {
        let row: ReferenceRow = serde_json::from_str(line).map_err(|_| REFERENCES)?;
        if row.lang.is_empty() || refs.insert(row.id, row).is_some() {
            return Err(REFERENCES);
        }
    }
    let root = manifest
        .canonicalize()
        .map_err(|_| MANIFEST)?
        .parent()
        .ok_or(MANIFEST)?
        .to_path_buf();
    let mut ids = HashSet::new();
    let mut clips = Vec::new();
    for line in lines(&manifest_bytes, MANIFEST)? {
        let row: ManifestRow = serde_json::from_str(line).map_err(|_| MANIFEST)?;
        if !ids.insert(row.runtime_id)
            || matches!(&row.clip_id, ClipId::Text(id) if id.is_empty())
            || row.language.is_empty()
            || row.language.len() > 16
            || !row
                .language
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'-')
            || row.file.as_os_str().is_empty()
            || row.file.is_absolute()
            || !(1..=MAX_CLIP_SAMPLES).contains(&row.samples)
            || !is_sha(&row.pcm_sha256)
        {
            return Err(MANIFEST);
        }
        let reference = refs.remove(&row.runtime_id).ok_or(REFERENCES)?;
        if reference.lang != row.language
            || reference
                .file
                .as_ref()
                .is_some_and(|f| row.file.strip_prefix("audio").ok() != Some(f))
            || reference
                .wav_sha256
                .as_ref()
                .is_some_and(|h| row.wav_sha256.as_ref() != Some(h))
        {
            return Err(REFERENCES);
        }
        let samples = audio(
            &root,
            &row.file,
            row.samples,
            &row.pcm_sha256,
            row.wav_sha256.as_deref(),
        )?;
        clips.push(Clip {
            runtime_id: row.runtime_id,
            language: row.language,
            samples,
            reference_words: crate::quality::normalize(&reference.reference),
        });
    }
    if !refs.is_empty() {
        return Err(REFERENCES);
    }
    Ok(Corpus {
        clips,
        manifest_sha256: manifest_sha256.into(),
        references_sha256: references_sha256.into(),
    })
}

fn audio(
    root: &Path,
    file: &Path,
    expected_samples: u32,
    expected_sha: &str,
    wav_sha: Option<&str>,
) -> Result<Vec<f32>> {
    let path = root.join(file).canonicalize().map_err(|_| AUDIO)?;
    if !path.starts_with(root) {
        return Err(AUDIO);
    }
    let max_bytes = u64::from(expected_samples) * 4 + (64 << 10);
    let mut bytes = Vec::new();
    File::open(&path)
        .map_err(|_| AUDIO)?
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| AUDIO)?;
    if bytes.len() as u64 > max_bytes {
        return Err(AUDIO);
    }
    if wav_sha.is_some_and(|digest| digest != hex(&sha256(&bytes))) {
        return Err(PCM_HASH);
    }
    let mut wav = hound::WavReader::new(bytes.as_slice()).map_err(|_| AUDIO)?;
    let spec = wav.spec();
    if spec.channels != 1
        || spec.sample_rate != SAMPLE_RATE
        || spec.bits_per_sample != 32
        || spec.sample_format != hound::SampleFormat::Float
        || wav.len() != expected_samples
    {
        return Err(AUDIO);
    }
    let mut samples = Vec::with_capacity(expected_samples as usize);
    let mut hasher = Sha256::new();
    hasher.update(PCM_DOMAIN);
    for sample in wav.samples::<f32>() {
        let value = sample.map_err(|_| AUDIO)?;
        if !value.is_finite() {
            return Err(AUDIO);
        }
        hasher.update(value.to_le_bytes());
        samples.push(value);
    }
    if samples.len() != expected_samples as usize || hex(&hasher.finalize()) != expected_sha {
        return Err(PCM_HASH);
    }
    Ok(samples)
}
