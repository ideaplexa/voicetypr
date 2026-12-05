//! A file upload on a local engine is decoded in windows cut at silence, one
//! engine turn per window, so a dictation waits at most for the window in
//! progress (see `engine_priority`).

use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

use crate::recording::file_jobs::TempAudio;

/// Provisional: fixed only once the dictation handover has been measured on
/// the Windows laptop (VOIC-13). Overridable with [`WINDOW_ENV`] for that run.
pub(crate) const DEFAULT_UPLOAD_WINDOW_SECS: u32 = 30;
const WINDOW_ENV: &str = "VOICETYPR_UPLOAD_WINDOW_SECS";
const WINDOW_SECS_RANGE: std::ops::RangeInclusive<u32> = 5..=120;

const SAMPLE_RATE: usize = 16_000;
/// The span whose loudness decides a cut: about one short pause.
const HOP: usize = SAMPLE_RATE / 10;

/// The window size in effect, read once.
pub(crate) fn window_secs() -> u32 {
    static WINDOW_SECS: OnceLock<u32> = OnceLock::new();
    *WINDOW_SECS.get_or_init(|| window_secs_from(std::env::var(WINDOW_ENV).ok().as_deref()))
}

/// Reads the window size at startup and logs it.
pub(crate) fn log_window_in_effect() {
    log::info!("upload_window: window_s={}", window_secs());
}

fn window_secs_from(raw: Option<&str>) -> u32 {
    raw.and_then(|value| value.trim().parse::<u32>().ok())
        .map_or(DEFAULT_UPLOAD_WINDOW_SECS, |secs| {
            secs.clamp(*WINDOW_SECS_RANGE.start(), *WINDOW_SECS_RANGE.end())
        })
}

/// Splits `samples` into windows of at most `window` samples. Each cut falls
/// at the quietest 100 ms in the second half of the window, so it lands in a
/// pause rather than inside a word.
fn cuts(samples: &[i16], window: usize) -> Vec<Range<usize>> {
    let mut windows = Vec::new();
    let mut start = 0;
    while samples.len() - start > window {
        let first_hop = start + window / 2;
        let last_hop = start + window - HOP;
        let loudness = |at: usize| -> u64 {
            samples[at..at + HOP]
                .iter()
                .map(|sample| u64::from(sample.unsigned_abs()))
                .sum()
        };
        let quietest = (first_hop..=last_hop)
            .step_by(HOP / 4)
            .min_by_key(|&at| loudness(at))
            .unwrap_or(last_hop);
        let cut = quietest + HOP / 2;
        windows.push(start..cut);
        start = cut;
    }
    if start < samples.len() || windows.is_empty() {
        windows.push(start..samples.len());
    }
    windows
}

/// One window of an upload, written as its own WAV (deleted on drop).
pub(crate) struct UploadWindow {
    pub(crate) audio: TempAudio,
    pub(crate) start_ms: u64,
    pub(crate) audio_ms: u64,
}

/// Cuts a normalised 16 kHz mono WAV into windows of [`window_secs`]; `None`
/// when it fits in one, so the caller decodes the file as it is.
pub(crate) fn split(path: &Path) -> Result<Option<Vec<UploadWindow>>, String> {
    let mut reader = hound::WavReader::open(path).map_err(|error| error.to_string())?;
    let spec = reader.spec();
    if spec.sample_rate as usize != SAMPLE_RATE || spec.channels != 1 {
        return Err("upload windows need 16 kHz mono audio".into());
    }
    let window = window_secs() as usize * SAMPLE_RATE;
    if reader.duration() as usize <= window {
        return Ok(None);
    }
    let samples = reader
        .samples::<i16>()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let to_ms = |samples: usize| (samples as u64 * 1000) / SAMPLE_RATE as u64;
    cuts(&samples, window)
        .into_iter()
        .map(|range| {
            let audio = TempAudio::new().map_err(|error| error.to_string())?;
            let mut writer =
                hound::WavWriter::create(audio.path(), spec).map_err(|error| error.to_string())?;
            for &sample in &samples[range.clone()] {
                writer
                    .write_sample(sample)
                    .map_err(|error| error.to_string())?;
            }
            writer.finalize().map_err(|error| error.to_string())?;
            Ok(UploadWindow {
                audio,
                start_ms: to_ms(range.start),
                audio_ms: to_ms(range.len()),
            })
        })
        .collect::<Result<Vec<_>, String>>()
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_override_is_clamped_and_falls_back_to_the_default() {
        assert_eq!(window_secs_from(None), DEFAULT_UPLOAD_WINDOW_SECS);
        assert_eq!(window_secs_from(Some("15")), 15);
        assert_eq!(window_secs_from(Some(" 60 ")), 60);
        assert_eq!(window_secs_from(Some("1")), 5);
        assert_eq!(window_secs_from(Some("0")), 5);
        assert_eq!(window_secs_from(Some("900")), 120);
        assert_eq!(window_secs_from(Some("-30")), DEFAULT_UPLOAD_WINDOW_SECS);
        assert_eq!(window_secs_from(Some("thirty")), DEFAULT_UPLOAD_WINDOW_SECS);
        assert_eq!(window_secs_from(Some("")), DEFAULT_UPLOAD_WINDOW_SECS);
    }

    /// Speech-like loudness with a silent pause centred at each of `pauses`
    /// (in samples).
    fn speech_with_pauses(len: usize, pauses: &[usize]) -> Vec<i16> {
        (0..len)
            .map(|at| {
                if pauses.iter().any(|&pause| at.abs_diff(pause) < HOP) {
                    0
                } else {
                    (((at % 97) as i16) - 48) * 200
                }
            })
            .collect()
    }

    #[test]
    fn windows_cover_the_file_once_and_cut_in_the_pauses() {
        let window = 10 * SAMPLE_RATE;
        let pauses = [7 * SAMPLE_RATE, 15 * SAMPLE_RATE];
        let samples = speech_with_pauses(22 * SAMPLE_RATE, &pauses);
        let windows = cuts(&samples, window);
        assert_eq!(windows.first().map(|w| w.start), Some(0));
        assert_eq!(windows.last().map(|w| w.end), Some(samples.len()));
        assert!(windows.windows(2).all(|pair| pair[0].end == pair[1].start));
        assert!(windows.iter().all(|w| !w.is_empty() && w.len() <= window));
        for (cut, pause) in windows.iter().skip(1).map(|w| w.start).zip(pauses) {
            assert!(
                cut.abs_diff(pause) < HOP,
                "a cut at {cut} misses the pause at {pause}"
            );
        }
    }

    #[test]
    fn a_file_shorter_than_a_window_is_one_window() {
        let samples = speech_with_pauses(3 * SAMPLE_RATE, &[]);
        assert_eq!(cuts(&samples, 10 * SAMPLE_RATE), vec![0..samples.len()]);
    }

    /// Word edits between two texts, ignoring case and punctuation.
    fn word_edits(a: &str, b: &str) -> (usize, usize) {
        let words = |text: &str| -> Vec<String> {
            text.split_whitespace()
                .map(|word| {
                    word.chars()
                        .filter(|c| c.is_alphanumeric())
                        .flat_map(char::to_lowercase)
                        .collect::<String>()
                })
                .filter(|word| !word.is_empty())
                .collect()
        };
        let (a, b) = (words(a), words(b));
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, left) in a.iter().enumerate() {
            let mut diagonal = row[0];
            row[0] = i + 1;
            for (j, right) in b.iter().enumerate() {
                let next = (diagonal + usize::from(left != right))
                    .min(row[j] + 1)
                    .min(row[j + 1] + 1);
                diagonal = row[j + 1];
                row[j + 1] = next;
            }
        }
        (row[b.len()], a.len())
    }

    /// Measures windowed decoding against one call on real speech; prints
    /// numbers only. VOICETYPR_WINDOW_ACCURACY_WAVS lists 16 kHz mono WAVs
    /// separated by \`:\`.
    #[test]
    #[ignore = "requires VOICETYPR_TEST_WHISPER_MODEL and VOICETYPR_WINDOW_ACCURACY_WAVS"]
    fn windowed_text_matches_one_call_on_real_speech() {
        let model = std::env::var("VOICETYPR_TEST_WHISPER_MODEL").unwrap();
        let clips = std::env::var("VOICETYPR_WINDOW_ACCURACY_WAVS").unwrap();
        let transcriber =
            crate::whisper::transcriber::Transcriber::new(Path::new(&model), false).unwrap();
        let decode = |path: &Path| {
            transcriber
                .transcribe_with_metadata_with_prompt(path, Some("en"), false, None, None, || false)
                .unwrap()
                .raw_text
        };
        let (mut all_edits, mut all_shift_edits, mut all_words) = (0, 0, 0);
        for (index, clip) in clips.split(':').enumerate() {
            let clip = Path::new(clip);
            let whole = decode(clip);
            let windows = split(clip)
                .unwrap()
                .expect("the clip is longer than a window");
            let windowed = windows
                .iter()
                .map(|window| decode(window.audio.path()).trim().to_string())
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            // The same file a quarter second later: how much one call's text
            // moves when nothing but the audio's alignment changes.
            let shifted = TempAudio::new().unwrap();
            {
                let mut reader = hound::WavReader::open(clip).unwrap();
                let mut writer = hound::WavWriter::create(shifted.path(), reader.spec()).unwrap();
                for _ in 0..SAMPLE_RATE / 4 {
                    writer.write_sample(0i16).unwrap();
                }
                for sample in reader.samples::<i16>() {
                    writer.write_sample(sample.unwrap()).unwrap();
                }
                writer.finalize().unwrap();
            }
            let (shift_edits, _) = word_edits(&whole, &decode(shifted.path()));
            let (edits, words) = word_edits(&whole, &windowed);
            eprintln!(
                "clip={index} windows={} words={words} edits={edits} wer_pct={:.2} shifted_edits={shift_edits} shifted_wer_pct={:.2}",
                windows.len(),
                100.0 * edits as f64 / words.max(1) as f64,
                100.0 * shift_edits as f64 / words.max(1) as f64
            );
            all_shift_edits += shift_edits;
            all_edits += edits;
            all_words += words;
        }
        eprintln!(
            "total words={all_words} edits={all_edits} wer_pct={:.2} shifted_edits={all_shift_edits} shifted_wer_pct={:.2} window_s={}",
            100.0 * all_edits as f64 / all_words.max(1) as f64,
            100.0 * all_shift_edits as f64 / all_words.max(1) as f64,
            window_secs()
        );
    }

    #[test]
    fn word_edits_counts_substitutions_insertions_and_deletions() {
        assert_eq!(word_edits("The cat sat.", "the cat sat"), (0, 3));
        assert_eq!(word_edits("the cat sat", "the dog sat down"), (2, 3));
        assert_eq!(word_edits("the cat sat", "cat sat"), (1, 3));
    }
}
