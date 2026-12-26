use std::collections::HashSet;
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use super::types::{
    MuseConfig, MuseError, MAX_KEYWORDS, MAX_KEYWORD_CHARS, MAX_PCM_BYTES, MAX_VOCAB_BYTES,
    SAMPLE_RATE,
};

pub(super) fn language_name(language: Option<&str>) -> Result<Option<&'static str>, MuseError> {
    let name = match language
        .unwrap_or("auto")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "auto" => return Ok(None),
        "ar" => "Arabic",
        "bn" => "Bengali",
        "nl" => "Dutch",
        "en" => "English",
        "fr" => "French",
        "de" => "German",
        "he" => "Hebrew",
        "hi" => "Hindi",
        "id" => "Indonesian",
        "it" => "Italian",
        "ja" => "Japanese",
        "kn" => "Kannada",
        "ko" => "Korean",
        "ms" => "Malay",
        "zh" => "Mandarin Chinese",
        "mr" => "Marathi",
        "pl" => "Polish",
        "pt" => "Portuguese",
        "es" => "Spanish",
        "tl" => "Tagalog",
        "ta" => "Tamil",
        "te" => "Telugu",
        "th" => "Thai",
        "tr" => "Turkish",
        "vi" => "Vietnamese",
        _ => return Err(MuseError::BadRequest),
    };
    Ok(Some(name))
}

pub(super) fn read_bounded(
    path: &Path,
    max: usize,
    invalid: MuseError,
    oversized: MuseError,
) -> Result<Vec<u8>, MuseError> {
    let metadata = path.metadata().ok().filter(|metadata| metadata.is_file());
    let Some(metadata) = metadata else {
        return Err(invalid);
    };
    if metadata.len() > max as u64 {
        return Err(oversized);
    }
    let mut bytes = Vec::new();
    if File::open(path)
        .and_then(|file| file.take(max as u64 + 1).read_to_end(&mut bytes))
        .is_err()
    {
        return Err(invalid);
    }
    if bytes.len() > max {
        return Err(oversized);
    }
    Ok(bytes)
}

pub(super) fn wav_pcm(wav: &[u8]) -> Result<&[u8], MuseError> {
    let mut cursor = Cursor::new(wav);
    let riff_len = hound::read_wave_header(&mut cursor).map_err(|_| MuseError::InvalidWav)?;
    // hound returns the total RIFF file size, including the first 8 bytes.
    if riff_len != wav.len() as u64 {
        return Err(MuseError::InvalidWav);
    }
    cursor.set_position(0);
    let mut reader = hound::WavReader::new(&mut cursor).map_err(|_| MuseError::InvalidWav)?;
    let spec = reader.spec();
    let data_len = reader.duration() as usize * 2;
    if spec.channels != 1
        || spec.sample_rate != SAMPLE_RATE as u32
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
        || data_len == 0
    {
        return Err(MuseError::InvalidWav);
    }
    // Confirm the reader consumes exactly two bytes per sample, including
    // for WAV_FORMAT_EXTENSIBLE files whose container width can differ.
    reader
        .samples::<i16>()
        .next()
        .ok_or(MuseError::InvalidWav)?
        .map_err(|_| MuseError::InvalidWav)?;
    let start = reader.into_inner().position() as usize - 2;
    if data_len > MAX_PCM_BYTES {
        return Err(MuseError::OversizedAudio);
    }
    wav.get(start..start + data_len)
        .ok_or(MuseError::InvalidWav)
}

fn keyword_list<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    lines
        .into_iter()
        .filter_map(|line| {
            let term = line.split_whitespace().collect::<Vec<_>>().join(" ");
            (!term.is_empty()
                && term.chars().count() <= MAX_KEYWORD_CHARS
                && !term.chars().any(char::is_control)
                && seen.insert(term.to_lowercase()))
            .then_some(term)
        })
        .take(MAX_KEYWORDS)
        .collect()
}

pub(super) fn keywords(path: Option<&Path>) -> Result<Vec<String>, MuseError> {
    let Some(path) = path else {
        return Ok(Vec::new());
    };
    let bytes = read_bounded(
        path,
        MAX_VOCAB_BYTES,
        MuseError::InvalidVocabulary,
        MuseError::InvalidVocabulary,
    )?;
    let source = std::str::from_utf8(&bytes).map_err(|_| MuseError::InvalidVocabulary)?;
    Ok(keyword_list(source.trim_start_matches('\u{feff}').lines()))
}

pub(super) fn configured_keywords(config: &MuseConfig<'_>) -> Result<Vec<String>, MuseError> {
    if let Some(words) = &config.keywords {
        return Ok(keyword_list(words.iter().map(String::as_str)));
    }
    keywords(config.vocabulary_file)
}
