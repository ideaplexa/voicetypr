//! Batch against live on real packs and speech, through the code a take runs.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::*;
use crate::audio::stream_tap::StreamTapSink;
use crate::tinyasr::engine::TinyAsrEngine;
use crate::transcription::request::CancellationToken;
use crate::writing::WritingSettings;

fn words(text: &str) -> Vec<String> {
    let keep = |c: char| c.is_alphanumeric() || ('\u{980}'..='\u{9ff}').contains(&c) || c == '\'';
    text.to_lowercase()
        .split(|c| !keep(c))
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn errors(reference: &[String], heard: &[String]) -> usize {
    let mut row: Vec<usize> = (0..=heard.len()).collect();
    for (i, said) in reference.iter().enumerate() {
        let mut next = vec![i + 1];
        for (j, word) in heard.iter().enumerate() {
            let swap = row[j] + usize::from(said != word);
            next.push(swap.min(row[j + 1] + 1).min(next[j] + 1));
        }
        row = next;
    }
    row[heard.len()]
}

fn samples(path: &Path) -> Vec<i16> {
    let reader = hound::WavReader::open(path).unwrap();
    assert_eq!(
        (reader.spec().sample_rate, reader.spec().channels),
        (16_000, 1)
    );
    if reader.spec().sample_format == hound::SampleFormat::Float {
        let to_i16 = |x: f32| (x * 32768.0).round() as i16;
        reader
            .into_samples::<f32>()
            .map(|x| to_i16(x.unwrap()))
            .collect()
    } else {
        reader.into_samples::<i16>().map(Result::unwrap).collect()
    }
}

fn percentiles(mut ms: Vec<f64>) -> String {
    ms.sort_by(f64::total_cmp);
    let at = |p: usize| ms[(ms.len() - 1) * p / 100];
    format!("p50={:.0} p95={:.0} ms", at(50), at(95))
}

/// `TINYASR_LIVE_PACKS`: a folder laid out like the app's models/tinyasr.
/// `TINYASR_LIVE_CLIPS`: a manifest.jsonl of 16 kHz mono `file` and `reference`.
/// `TINYASR_LIVE_LANGUAGE`: a code, or `auto`. Optional: `_COUNT` clips
/// after `_SKIP`, `_QUIETER` to divide the level by, `_SILENCE_MS` of silence
/// between the last word and key-up, and `_PACED=1` to feed in real time.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires local model files and speech fixtures"]
async fn a_live_final_matches_the_batch_decode() {
    let var = |name: &str| std::env::var(format!("TINYASR_LIVE_{name}")).ok();
    let number = |name: &str| var(name).map(|value| value.parse::<usize>().unwrap());
    let dir = PathBuf::from(var("PACKS").unwrap());
    let manifest = PathBuf::from(var("CLIPS").unwrap());
    let language = var("LANGUAGE").unwrap();
    let paced = var("PACED").is_some();
    let quieter = number("QUIETER").unwrap_or(1) as i16;
    let silence = vec![0_i16; number("SILENCE_MS").unwrap_or(0) * 16];
    let manifest_text = std::fs::read_to_string(&manifest).unwrap();
    let clips = manifest_text
        .lines()
        .skip(number("SKIP").unwrap_or(0))
        .take(number("COUNT").unwrap_or(usize::MAX));

    let finals = Finals::default();
    let (cancel, mut batch) = (CancellationToken::new(), TinyAsrEngine::default());
    let (mut total, mut batch_errors, mut live_errors) = (0, 0, 0);
    let (mut batch_ms, mut live_ms) = (Vec::new(), Vec::new());
    let (mut fallbacks, mut short_tails, mut other_language) = (0, 0, 0);
    for (take, line) in clips.enumerate() {
        let clip: serde_json::Value = serde_json::from_str(line).unwrap();
        let file = manifest
            .with_file_name("")
            .join(clip["file"].as_str().unwrap());
        let mut audio: Vec<i16> = samples(&file).iter().map(|x| x / quieter).collect();
        audio.extend(&silence);
        let reference = words(clip["reference"].as_str().unwrap());

        let to_f32 = |pcm: &[i16]| {
            pcm.iter()
                .map(|x| f32::from(*x) / 32768.0)
                .collect::<Vec<_>>()
        };
        let (pcm, _) = crate::audio::normalizer::normalize_samples(to_f32(&audio));
        let pcm = to_f32(&pcm);
        let settings = WritingSettings::default();
        let began = Instant::now();
        let (text, spoken) = batch
            .decode(&dir, &pcm, &language, &[], &settings, &cancel)
            .unwrap();
        // The first decode also loads the pack.
        if take > 0 {
            batch_ms.push(began.elapsed().as_secs_f64() * 1e3);
        }
        let batch_words = words(&text);

        let packs = Packs::new(dir.clone(), Vec::new(), WritingSettings::default);
        let (take, emit) = (take as u64 + 1, Arc::new(|_| {}));
        let mut sink = open_with(
            &finals,
            take,
            &language,
            packs,
            (16_000, 1),
            emit,
            Arc::new(|_| {}),
            |_| true,
        )
        .unwrap();
        for frame in audio.chunks(1600) {
            sink.send_frame(frame);
            // Without pacing, still never further behind than a real take.
            while !paced && sink.shared.queued.load(Ordering::SeqCst) > 1 {
                std::thread::sleep(Duration::from_millis(1));
            }
            if paced {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let began = Instant::now();
        sink.finalize(0);
        let phrases = |_: &str| Vec::new();
        let live = finals.take(take, &language, phrases, &cancel).await;
        let live_words = match live {
            Some(live) => {
                other_language += usize::from(live.language != spoken);
                words(&live.text)
            }
            None => {
                fallbacks += 1;
                let decoded = batch.decode(&dir, &pcm, &language, &[], &settings, &cancel);
                words(&decoded.unwrap().0)
            }
        };
        live_ms.push(began.elapsed().as_secs_f64() * 1e3);
        total += reference.len();
        batch_errors += errors(&reference, &batch_words);
        live_errors += errors(&reference, &live_words);
        short_tails += usize::from(
            live_words.len() + 2 <= batch_words.len() && live_words.last() != batch_words.last(),
        );
    }
    let wer = |errors: usize| errors as f64 * 100.0 / total as f64;
    println!(
        "{language}: {total} words, batch WER {:.2}% {}, live WER {:.2}% {}, \
         {fallbacks} fallbacks, {short_tails} short tails, {other_language} other language",
        wer(batch_errors),
        percentiles(batch_ms),
        wer(live_errors),
        percentiles(live_ms),
    );
    assert_eq!(short_tails, 0);
    assert!(wer(live_errors) <= wer(batch_errors) + 0.3);
}
