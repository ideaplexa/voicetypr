//! A take past the encoder's 35 s, decoded chunk by chunk on the one worker.
//! Nothing of a long take reaches the user before its last chunk, so a failed
//! chunk discards the text so far and the whole take runs on Core ML.

use voicetypr_speech::chunking::{join_chunks, split_cohere_35s};

use super::worker::{Failure, Output, Stats, Worker};

/// One chunk is a plain worker take. With more, every failure but a cancel is
/// reported as before the first token, which the caller turns into a fallback.
pub(super) async fn transcribe(
    worker: &mut Worker,
    pcm: &[f32],
    language: &str,
    stop: impl Fn() -> bool,
) -> Result<Output, Failure> {
    let chunks = split_cohere_35s(pcm);
    if chunks.len() <= 1 {
        return worker.transcribe(pcm, language, stop).await;
    }
    let mut texts = Vec::with_capacity(chunks.len());
    let mut total = Stats::default();
    for chunk in chunks {
        if stop() {
            return Err(Failure::Cancelled);
        }
        let output = worker
            .transcribe(&pcm[chunk.start..chunk.end], language, &stop)
            .await
            .map_err(|failure| match failure {
                Failure::Error { code, .. } => Failure::Error {
                    code,
                    first_token: false,
                },
                Failure::Lost { .. } => Failure::Lost { first_token: false },
                Failure::Cancelled => Failure::Cancelled,
            })?;
        let stats = output.stats;
        total.frames = total.frames.saturating_add(stats.frames);
        total.tokens = total.tokens.saturating_add(stats.tokens);
        total.passes = total.passes.saturating_add(stats.passes);
        total.accepted = total.accepted.saturating_add(stats.accepted);
        total.spec |= stats.spec;
        total.encode_us = total.encode_us.saturating_add(stats.encode_us);
        total.decode_us = total.decode_us.saturating_add(stats.decode_us);
        texts.push(output.text);
    }
    let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
    Ok(Output {
        text: join_chunks(&texts, language),
        stats: total,
    })
}
