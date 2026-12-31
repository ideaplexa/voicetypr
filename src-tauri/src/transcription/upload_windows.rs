//! A file upload on a local engine is decoded in windows cut at silence, one
//! engine turn per window, so a dictation waits at most for the window in
//! progress (see `engine_priority`). Windows are read and written one at a
//! time, so an upload of any length holds one window in memory and on disk.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use crate::recording::file_jobs::TempAudio;
use crate::transcription::{
    TranscriptionJob, TranscriptionResult, TranscriptionSegment, TranscriptionWord,
};

/// From the Windows laptop measurement (VOIC-13, 6 Dec): at 15 s every
/// dictation waited under 2 s and uploads took 7% longer.
pub(crate) const DEFAULT_UPLOAD_WINDOW_SECS: u32 = 15;
const WINDOW_ENV: &str = "VOICETYPR_UPLOAD_WINDOW_SECS";
const WINDOW_SECS_RANGE: std::ops::RangeInclusive<u32> = 5..=120;

const SAMPLE_RATE: usize = 16_000;
/// The span whose loudness decides a cut: about one short pause.
const HOP: usize = SAMPLE_RATE / 10;
/// How much of the previous window's text leads the next window's prompt, so
/// a sentence that runs across a cut keeps its context: at most this many
/// words and characters (text without spaces counts by characters).
const CONTEXT_WORDS: usize = 24;
const CONTEXT_CHARS: usize = 120;
/// Samples read or written between checks for a cancel.
const CANCEL_CHECK: usize = SAMPLE_RATE;

/// The window size in effect, read once.
pub(crate) fn window_secs() -> u32 {
    window_secs_for(false)
}

const LONG_TDT_SECS: u32 = 90;

fn window_secs_for(long_tdt: bool) -> u32 {
    static OVERRIDE: OnceLock<Option<String>> = OnceLock::new();
    let raw = OVERRIDE.get_or_init(|| std::env::var(WINDOW_ENV).ok());
    window_secs_from(raw.as_deref(), long_tdt)
}

/// Reads the window size at startup and logs it.
pub(crate) fn log_window_in_effect() {
    log::info!(
        "upload_window: window_s={} tdt_window_s={}",
        window_secs(),
        window_secs_for(cfg!(target_os = "macos"))
    );
}

fn window_secs_from(raw: Option<&str>, long_tdt: bool) -> u32 {
    let default = if long_tdt {
        LONG_TDT_SECS
    } else {
        DEFAULT_UPLOAD_WINDOW_SECS
    };
    raw.and_then(|value| value.trim().parse::<u32>().ok())
        .map_or(default, |secs| {
            secs.clamp(*WINDOW_SECS_RANGE.start(), *WINDOW_SECS_RANGE.end())
        })
}

/// Where to end a window that starts at `samples[0]` and fills all of it: at
/// the quietest 100 ms in its second half (last 30 s at most), so the cut
/// lands in a pause rather than inside a word.
fn cut(samples: &[i16], unread: usize) -> usize {
    let window = samples.len();
    let loudness = |at: usize| -> u64 {
        samples[at..at + HOP]
            .iter()
            .map(|sample| u64::from(sample.unsigned_abs()))
            .sum()
    };
    // Search only cuts that leave at least two seconds for the final decode.
    let reserve = (2 * SAMPLE_RATE).saturating_sub(unread);
    let last_hop = (window - HOP).min(window.saturating_sub(reserve + HOP / 2));
    let first = window - (window / 2).min(30 * SAMPLE_RATE);
    let quietest = (first..=last_hop)
        .step_by(HOP / 4)
        .min_by_key(|&at| loudness(at))
        .unwrap_or(last_hop);
    quietest + HOP / 2
}

/// One window of an upload, written as its own WAV (deleted on drop).
pub(crate) struct UploadWindow {
    pub(crate) audio: TempAudio,
    pub(crate) start_ms: u64,
    pub(crate) audio_ms: u64,
}

/// Reads a normalised 16 kHz mono WAV one window at a time.
pub(crate) struct Windows {
    reader: hound::WavReader<BufReader<File>>,
    spec: hound::WavSpec,
    window: usize,
    buffered: Vec<i16>,
    start: usize,
    unread: usize,
}

impl Windows {
    /// `None` when the file fits in one window, so the caller decodes it as
    /// it is.
    pub(crate) fn open(path: &Path) -> Result<Option<Self>, String> {
        Self::open_for(path, false)
    }

    pub(crate) fn open_for(path: &Path, long_tdt: bool) -> Result<Option<Self>, String> {
        Self::open_with(path, window_secs_for(long_tdt) as usize * SAMPLE_RATE)
    }

    pub(crate) fn open_with(path: &Path, window: usize) -> Result<Option<Self>, String> {
        let reader = hound::WavReader::open(path).map_err(|error| error.to_string())?;
        let spec = reader.spec();
        if spec.sample_rate as usize != SAMPLE_RATE
            || spec.channels != 1
            || spec.bits_per_sample != 16
            || spec.sample_format != hound::SampleFormat::Int
        {
            return Err("upload windows need 16 kHz mono 16-bit audio".into());
        }
        let unread = reader.len() as usize;
        if unread <= window {
            return Ok(None);
        }
        Ok(Some(Self {
            reader,
            spec,
            window,
            buffered: Vec::with_capacity(window),
            start: 0,
            unread,
        }))
    }

    /// Cuts and writes the next window; `None` after the last one, or once
    /// `cancel` is set. Blocking.
    pub(crate) fn next_window(
        &mut self,
        cancel: &AtomicBool,
    ) -> Result<Option<UploadWindow>, String> {
        let cancelled = || cancel.load(Ordering::SeqCst);
        let wanted = self.window - self.buffered.len();
        for (read, sample) in self.reader.samples::<i16>().take(wanted).enumerate() {
            if read % CANCEL_CHECK == 0 && cancelled() {
                return Ok(None);
            }
            self.buffered
                .push(sample.map_err(|error| error.to_string())?);
            self.unread -= 1;
        }
        if self.buffered.is_empty() {
            return Ok(None);
        }
        let end = if self.unread == 0 {
            self.buffered.len()
        } else {
            cut(&self.buffered, self.unread)
        };
        let audio = TempAudio::new().map_err(|error| error.to_string())?;
        let mut writer =
            hound::WavWriter::create(audio.path(), self.spec).map_err(|error| error.to_string())?;
        for (written, &sample) in self.buffered[..end].iter().enumerate() {
            if written % CANCEL_CHECK == 0 && cancelled() {
                return Ok(None);
            }
            writer
                .write_sample(sample)
                .map_err(|error| error.to_string())?;
        }
        writer.finalize().map_err(|error| error.to_string())?;
        let to_ms = |samples: usize| (samples as u64 * 1000) / SAMPLE_RATE as u64;
        let window = UploadWindow {
            audio,
            start_ms: to_ms(self.start),
            audio_ms: to_ms(end),
        };
        self.buffered.drain(..end);
        self.start += end;
        Ok(Some(window))
    }
}

/// The engine class for audio that cannot be cut into windows (not 16 kHz mono
/// 16-bit): a long file still yields to dictations, decoded whole.
pub(crate) fn class_of_unwindowed(path: &Path) -> crate::transcription::engine_priority::EngineUse {
    use crate::transcription::engine_priority::EngineUse;
    let long = hound::WavReader::open(path).is_ok_and(|reader| {
        let spec = reader.spec();
        u64::from(reader.duration()) > u64::from(window_secs()) * u64::from(spec.sample_rate)
    });
    if long {
        EngineUse::UploadWindow
    } else {
        EngineUse::Dictation
    }
}

/// The prompt for the window after one whose text was `previous`: the end of
/// `previous`, then the request's own prompt. Whisper keeps the end of a long
/// prompt, so the request's prompt (style hint, vocabulary) is the part kept.
pub(crate) fn window_prompt(base: Option<&str>, previous: &str) -> Option<String> {
    let words = previous.split_whitespace().collect::<Vec<_>>();
    let tail = words[words.len().saturating_sub(CONTEXT_WORDS)..].join(" ");
    let skip = tail.chars().count().saturating_sub(CONTEXT_CHARS);
    let tail = tail.chars().skip(skip).collect::<String>();
    let tail = tail.trim();
    match (base.filter(|base| !base.is_empty()), tail.is_empty()) {
        (base, true) => base.map(str::to_owned),
        (Some(base), false) => Some(format!("{tail} {base}")),
        (None, false) => Some(tail.to_owned()),
    }
}

/// The upload's result from its windows' results, in order: the texts joined,
/// segment and word times moved to the file's timeline, and timings summed.
pub(crate) fn join(
    job: &TranscriptionJob,
    parts: Vec<(u64, TranscriptionResult)>,
) -> TranscriptionResult {
    let text = parts
        .iter()
        .map(|(_, part)| part.raw_text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut joined = TranscriptionResult::new(job, text);
    joined.gemini_smart_cleanup =
        !parts.is_empty() && parts.iter().all(|(_, part)| part.gemini_smart_cleanup);
    let shift = |at: Option<u64>, by: u64| at.map(|ms| ms + by);
    let sum = |total: Option<u64>, add: Option<u64>| match (total, add) {
        (Some(total), Some(add)) => Some(total + add),
        (total, add) => total.or(add),
    };
    let mut language = None;
    for (start_ms, part) in parts {
        joined.whisper_style_hint_sent |= part.whisper_style_hint_sent;
        language = language.or(part.transcript_language);
        if let Some(segments) = part.segments {
            joined
                .segments
                .get_or_insert_with(Vec::new)
                .extend(segments.into_iter().map(|segment| TranscriptionSegment {
                    start_ms: shift(segment.start_ms, start_ms),
                    end_ms: shift(segment.end_ms, start_ms),
                    ..segment
                }));
        }
        if let Some(words) = part.words {
            joined
                .words
                .get_or_insert_with(Vec::new)
                .extend(words.into_iter().map(|word| TranscriptionWord {
                    start_ms: shift(word.start_ms, start_ms),
                    end_ms: shift(word.end_ms, start_ms),
                    ..word
                }));
        }
        let timings = &mut joined.timings;
        timings.audio_duration_ms = sum(timings.audio_duration_ms, part.timings.audio_duration_ms);
        timings.processing_duration_ms = sum(
            timings.processing_duration_ms,
            part.timings.processing_duration_ms,
        );
        timings.spans_ms = match (timings.spans_ms.take(), part.timings.spans_ms) {
            (Some(serde_json::Value::Object(mut total)), Some(serde_json::Value::Object(add))) => {
                for (key, value) in add {
                    let added = total
                        .get(&key)
                        .and_then(serde_json::Value::as_u64)
                        .zip(value.as_u64());
                    total.insert(key, added.map_or(value, |(a, b)| (a + b).into()));
                }
                Some(serde_json::Value::Object(total))
            }
            (total, add) => total.or(add),
        };
    }
    joined.with_transcript_language(language)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_override_is_clamped_and_falls_back_to_the_default() {
        assert_eq!(window_secs_from(None, false), DEFAULT_UPLOAD_WINDOW_SECS);
        assert_eq!(window_secs_from(Some("15"), false), 15);
        assert_eq!(window_secs_from(Some(" 60 "), false), 60);
        assert_eq!(window_secs_from(Some("1"), false), 5);
        assert_eq!(window_secs_from(Some("0"), false), 5);
        assert_eq!(window_secs_from(Some("900"), false), 120);
        assert_eq!(
            window_secs_from(Some("-30"), false),
            DEFAULT_UPLOAD_WINDOW_SECS
        );
        assert_eq!(
            window_secs_from(Some("thirty"), false),
            DEFAULT_UPLOAD_WINDOW_SECS
        );
        assert_eq!(
            window_secs_from(Some(""), false),
            DEFAULT_UPLOAD_WINDOW_SECS
        );
    }

    #[test]
    fn coreml_tdt_keeps_long_windows_and_respects_the_override() {
        assert_eq!(window_secs_from(None, true), 90);
        assert_eq!(window_secs_from(Some("15"), true), 15);
        let pause = 73 * SAMPLE_RATE;
        let samples = speech_with_pauses(90 * SAMPLE_RATE, &[49 * SAMPLE_RATE, pause]);
        assert!(cut(&samples, 2 * SAMPLE_RATE).abs_diff(pause) < HOP);
    }

    #[test]
    fn short_overflow_keeps_two_seconds_even_with_a_quieter_late_pause() {
        let window = 90 * SAMPLE_RATE;
        let mut audio = vec![900; window];
        audio[80 * SAMPLE_RATE..81 * SAMPLE_RATE].fill(200);
        audio[window - 2 * HOP..].fill(0);
        let end = cut(&audio, HOP);
        assert!(window + HOP - end >= 2 * SAMPLE_RATE);
        assert!((80 * SAMPLE_RATE..81 * SAMPLE_RATE).contains(&end));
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

    fn wav(samples: &[i16]) -> TempAudio {
        let audio = TempAudio::new().unwrap();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: SAMPLE_RATE as u32,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(audio.path(), spec).unwrap();
        for &sample in samples {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        audio
    }

    fn read(window: &UploadWindow) -> Vec<i16> {
        hound::WavReader::open(window.audio.path())
            .unwrap()
            .samples::<i16>()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn windows_cover_the_file_once_and_cut_in_the_pauses() {
        let window = 10 * SAMPLE_RATE;
        let pauses = [7 * SAMPLE_RATE, 15 * SAMPLE_RATE];
        let samples = speech_with_pauses(22 * SAMPLE_RATE, &pauses);
        let file = wav(&samples);
        let mut windows = Windows::open_with(file.path(), window).unwrap().unwrap();
        let mut rebuilt = Vec::new();
        let mut starts = Vec::new();
        while let Some(next) = windows.next_window(&AtomicBool::new(false)).unwrap() {
            let audio = read(&next);
            assert!(!audio.is_empty() && audio.len() <= window);
            assert_eq!(
                next.start_ms,
                rebuilt.len() as u64 * 1000 / SAMPLE_RATE as u64
            );
            starts.push(rebuilt.len());
            rebuilt.extend(audio);
        }
        assert_eq!(rebuilt, samples, "every sample once, in order");
        assert_eq!(starts.len(), 3);
        for (cut, pause) in starts.iter().skip(1).zip(pauses) {
            assert!(
                cut.abs_diff(pause) < HOP,
                "a cut at {cut} misses the pause at {pause}"
            );
        }
    }

    #[test]
    fn a_cancel_stops_cutting_without_a_window() {
        let file = wav(&speech_with_pauses(22 * SAMPLE_RATE, &[]));
        let mut windows = Windows::open_with(file.path(), 10 * SAMPLE_RATE)
            .unwrap()
            .unwrap();
        assert!(windows
            .next_window(&AtomicBool::new(true))
            .unwrap()
            .is_none());
    }

    #[test]
    fn a_file_that_fits_in_a_window_is_not_cut() {
        let file = wav(&speech_with_pauses(3 * SAMPLE_RATE, &[]));
        assert!(Windows::open_with(file.path(), 10 * SAMPLE_RATE)
            .unwrap()
            .is_none());
    }

    #[test]
    fn the_next_window_is_prompted_with_the_end_of_the_previous_one() {
        let previous = (0..30).map(|n| n.to_string()).collect::<Vec<_>>().join(" ");
        let tail = (6..30).map(|n| n.to_string()).collect::<Vec<_>>().join(" ");
        assert_eq!(window_prompt(None, &previous), Some(tail.clone()));
        assert_eq!(
            window_prompt(Some("Hint."), &previous),
            Some(format!("{tail} Hint.")),
            "the request's prompt comes last, where Whisper keeps it"
        );
        assert_eq!(window_prompt(Some("Hint."), "  "), Some("Hint.".into()));
        assert_eq!(window_prompt(None, ""), None);
        let unspaced = "字".repeat(500);
        let prompt = window_prompt(Some("Hint."), &unspaced).unwrap();
        assert_eq!(prompt, format!("{} Hint.", "字".repeat(CONTEXT_CHARS)));
    }

    #[test]
    fn joined_windows_keep_their_place_on_the_file_timeline() {
        let job = TranscriptionJob {
            source: crate::transcription::TranscriptionSource::AudioFile,
            engine: "whisper".into(),
            model: "base".into(),
            spoken_language: None,
            task: crate::transcription::TranscriptionTask::Transcribe,
        };
        let part = |text: &str, start: u64, end: u64| {
            TranscriptionResult::new(&job, text)
                .with_segments(vec![TranscriptionSegment {
                    text: text.into(),
                    start_ms: Some(start),
                    end_ms: Some(end),
                    speaker_id: None,
                }])
                .with_audio_duration_ms(Some(end))
        };
        let joined = join(
            &job,
            vec![
                (0, part("first part ", 0, 29_000)),
                (29_000, part("", 0, 1_000)),
                (30_000, part(" second part", 500, 20_000)),
            ],
        );
        assert_eq!(joined.raw_text, "first part second part");
        let segments = joined.segments.unwrap();
        assert_eq!(segments[2].start_ms, Some(30_500));
        assert_eq!(segments[2].end_ms, Some(50_000));
        assert_eq!(joined.timings.audio_duration_ms, Some(50_000));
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

    /// Measures windowed decoding against one call on real speech, next to
    /// a control (the same file a quarter second later, in one call); prints
    /// numbers only. VOICETYPR_WINDOW_ACCURACY_WAVS lists 16 kHz mono WAVs
    /// separated by \`:\`.
    #[test]
    #[ignore = "requires VOICETYPR_TEST_WHISPER_MODEL and VOICETYPR_WINDOW_ACCURACY_WAVS"]
    fn windowed_text_matches_one_call_on_real_speech() {
        let model = std::env::var("VOICETYPR_TEST_WHISPER_MODEL").unwrap();
        let clips = std::env::var("VOICETYPR_WINDOW_ACCURACY_WAVS").unwrap();
        let transcriber =
            crate::whisper::transcriber::Transcriber::new(Path::new(&model), false).unwrap();
        let decode = |path: &Path, prompt: Option<&str>| {
            transcriber
                .transcribe_with_metadata_with_prompt(path, Some("en"), false, prompt, None, || {
                    false
                })
                .unwrap()
                .raw_text
        };
        let (mut windowed_edits, mut bare_edits, mut shifted_edits, mut all_words) = (0, 0, 0, 0);
        for (index, clip) in clips.split(':').enumerate() {
            let clip = Path::new(clip);
            let whole = decode(clip, None);
            let mut windows = Windows::open(clip).unwrap().expect("longer than a window");
            let (mut windowed, mut bare, mut count) = (Vec::new(), Vec::new(), 0);
            while let Some(window) = windows.next_window(&AtomicBool::new(false)).unwrap() {
                let previous = windowed.last().map_or("", String::as_str);
                let prompt = window_prompt(None, previous);
                windowed.push(
                    decode(window.audio.path(), prompt.as_deref())
                        .trim()
                        .to_string(),
                );
                bare.push(decode(window.audio.path(), None).trim().to_string());
                count += 1;
            }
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
            let (edits, words) = word_edits(&whole, &windowed.join(" "));
            let (bare_clip_edits, _) = word_edits(&whole, &bare.join(" "));
            let (shift_edits, _) = word_edits(&whole, &decode(shifted.path(), None));
            eprintln!(
                "clip={index} windows={count} words={words} windowed_edits={edits} no_context_edits={bare_clip_edits} shifted_edits={shift_edits}"
            );
            windowed_edits += edits;
            bare_edits += bare_clip_edits;
            shifted_edits += shift_edits;
            all_words += words;
        }
        let pct = |edits: usize| 100.0 * edits as f64 / all_words.max(1) as f64;
        eprintln!(
            "total words={all_words} windowed_wer_pct={:.2} no_context_wer_pct={:.2} shifted_wer_pct={:.2} window_s={}",
            pct(windowed_edits),
            pct(bare_edits),
            pct(shifted_edits),
            window_secs()
        );
        assert!(
            pct(windowed_edits) <= pct(shifted_edits) + 2.0,
            "windows move the text more than a quarter-second shift does"
        );
    }

    #[test]
    fn word_edits_counts_substitutions_insertions_and_deletions() {
        assert_eq!(word_edits("The cat sat.", "the cat sat"), (0, 3));
        assert_eq!(word_edits("the cat sat", "the dog sat down"), (2, 3));
        assert_eq!(word_edits("the cat sat", "cat sat"), (1, 3));
    }
}
