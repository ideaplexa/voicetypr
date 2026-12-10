//! `score`: word errors of several arms' texts, read as JSON lines from stdin
//! (never from a file), against a pinned corpus' references with the
//! speech-bench normaliser. Prints aggregates only.

use serde_json::{json, Value};
use speech_bench::{
    args::Args,
    corpus,
    quality::{normalize, word_errors},
};
use std::{collections::BTreeMap, ffi::OsString, io::BufRead};

pub fn run(items: &[String]) -> Result<(), &'static str> {
    let mut args = Args::parse(items.iter().map(OsString::from)).map_err(|_| "ARGUMENTS")?;
    let manifest = args.path("manifest").map_err(|_| "ARGUMENTS")?;
    let manifest_sha = args.sha256("manifest-sha256").map_err(|_| "ARGUMENTS")?;
    let references = args.path("references").map_err(|_| "ARGUMENTS")?;
    let references_sha = args.sha256("references-sha256").map_err(|_| "ARGUMENTS")?;
    let base = args.text("base").map_err(|_| "ARGUMENTS")?;
    let per_clip = match (args.opt_text("per-clip-arm"), args.opt_path("per-clip-out")) {
        (Ok(Some(arm)), Ok(Some(path))) => Some((arm, path)),
        (Ok(None), Ok(None)) => None,
        _ => return Err("ARGUMENTS"),
    };
    args.finish().map_err(|_| "ARGUMENTS")?;
    let corpus = corpus::load(&manifest, &manifest_sha, &references, &references_sha)
        .map_err(|_| "CORPUS")?;
    let clips = corpus.clips.len();
    let mut texts: BTreeMap<String, Vec<Option<Vec<String>>>> = BTreeMap::new();
    let mut tokens: BTreeMap<String, Vec<Option<String>>> = BTreeMap::new();
    for line in std::io::stdin().lock().lines() {
        let line = line.map_err(|_| "INPUT")?;
        let row: Value = serde_json::from_str(&line).map_err(|_| "INPUT")?;
        let (Some(clip), Some(arm), Some(text)) = (
            row["clip"].as_u64().map(|c| c as usize),
            row["arm"].as_str(),
            row["text"].as_str(),
        ) else {
            return Err("INPUT");
        };
        let slot = texts
            .entry(arm.to_owned())
            .or_insert_with(|| vec![None; clips]);
        if clip >= clips || slot[clip].replace(normalize(text)).is_some() {
            return Err("INPUT");
        }
        if let Some(digest) = row["tokens_sha256"].as_str() {
            tokens
                .entry(arm.to_owned())
                .or_insert_with(|| vec![None; clips])[clip] = Some(digest.to_owned());
        }
    }
    let complete = |v: &Vec<Option<Vec<String>>>| v.iter().all(Option::is_some);
    let base_texts: Vec<Vec<String>> = texts
        .get(&base)
        .filter(|v| complete(v))
        .ok_or("BASE")?
        .iter()
        .flatten()
        .cloned()
        .collect();
    let words = corpus.words();
    let errors = |hyp: &[Vec<String>]| -> Vec<i64> {
        corpus
            .clips
            .iter()
            .zip(hyp)
            .map(|(c, h)| i64::from(word_errors(&c.reference_words, h)))
            .collect()
    };
    let base_errors = errors(&base_texts);
    let mut arms = serde_json::Map::new();
    for (arm, slot) in &texts {
        if !complete(slot) {
            return Err("INCOMPLETE");
        }
        let hyp: Vec<Vec<String>> = slot.iter().flatten().cloned().collect();
        let own = errors(&hyp);
        let deltas: Vec<i64> = own.iter().zip(&base_errors).map(|(a, b)| a - b).collect();
        let mut by_language: BTreeMap<&str, [i64; 3]> = BTreeMap::new();
        for ((clip, e), d) in corpus.clips.iter().zip(&own).zip(&deltas) {
            let entry = by_language.entry(clip.language.as_str()).or_default();
            entry[0] += clip.reference_words.len() as i64;
            entry[1] += e;
            entry[2] += d;
        }
        let total: i64 = own.iter().sum();
        let token_identical = match (tokens.get(arm), tokens.get(&base)) {
            (Some(a), Some(b)) => Some(
                a.iter()
                    .zip(b)
                    .filter(|(x, y)| x.is_some() && x == y)
                    .count(),
            ),
            _ => None,
        };
        if let Some((_, path)) = per_clip.as_ref().filter(|(a, _)| a == arm) {
            let rows: Vec<Value> = own
                .iter()
                .enumerate()
                .map(|(i, e)| json!({ "errors": e, "tokens_sha256": tokens.get(arm).and_then(|t| t[i].clone()) }))
                .collect();
            let body = json!({ "manifest_sha256": corpus.manifest_sha256, "references_sha256": corpus.references_sha256, "arm": arm, "clips": rows });
            let mut file = speech_bench::output::create(path).map_err(|_| "OUTPUT")?;
            std::io::Write::write_all(&mut file, format!("{body}\n").as_bytes())
                .map_err(|_| "OUTPUT")?;
        }
        arms.insert(arm.clone(), json!({
            "errors": total,
            "wer_pct": 100.0 * total as f64 / words as f64,
            "delta_errors_vs_base": deltas.iter().sum::<i64>(),
            "delta_wer_pp_vs_base": 100.0 * deltas.iter().sum::<i64>() as f64 / words as f64,
            "max_clip_delta_vs_base": deltas.iter().max(),
            "clips_worse_than_base": deltas.iter().filter(|&&d| d > 0).count(),
            "clips_better_than_base": deltas.iter().filter(|&&d| d < 0).count(),
            "clips_worse_by_more_than_2": deltas.iter().filter(|&&d| d > 2).count(),
            "clips_token_identical_to_base": token_identical,
            "clips_normalised_text_identical_to_base": hyp.iter().zip(&base_texts).filter(|(a, b)| a == b).count(),
            "word_distance_to_base": hyp.iter().zip(&base_texts).map(|(h, b)| u64::from(word_errors(b, h))).sum::<u64>(),
            "by_language": by_language.iter().map(|(l, [w, e, d])| (l.to_string(), json!({"words": w, "errors": e, "delta_vs_base": d}))).collect::<serde_json::Map<_, _>>(),
        }));
    }
    println!(
        "{}",
        json!({
            "corpus": { "manifest_sha256": corpus.manifest_sha256, "references_sha256": corpus.references_sha256,
                "clips": clips, "words": words, "audio_seconds": corpus.audio_seconds() },
            "base": base, "arms": arms,
        })
    );
    Ok(())
}
