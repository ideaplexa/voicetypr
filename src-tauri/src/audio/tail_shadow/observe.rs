use std::io::{Read, Seek};
use std::time::Instant;

use super::load::load;
use super::measure::measure;
use super::route::route_class;
use super::timings::ms;
use super::{Facts, Inputs, Record, Route, Take};

/// A take the worker could not read (busy slot, missing file) still leaves a line.
pub(in crate::audio) fn skip(inputs: Inputs, status: &'static str) {
    let mut record = Record::skipped(status);
    record.engine = inputs.context.engine;
    log_record(&record);
}

/// Runs on the VAD-shadow worker after the take was delivered. `stopping` is
/// checked again right before the native Silero call; a quit drops the line.
pub(in crate::audio) fn observe(
    inputs: Inputs,
    reader: &mut (impl Read + Seek),
    stopping: impl Fn() -> bool,
) {
    let started = Instant::now();
    let score = |samples: &[f32]| {
        if stopping() {
            return Err("quit");
        }
        Ok(super::silero_vad::speech_probabilities(samples).ok())
    };
    let mut record = match load(&inputs, reader, started, score) {
        Ok(loaded) => {
            let take = Take {
                samples: &loaded.samples,
                cut: loaded.cut,
                silero: loaded
                    .probabilities
                    .as_deref()
                    .map(|p| (loaded.silero_start, p)),
            };
            let route = route_class(inputs.timings.microphone.as_deref());
            measure(&take, &facts(&inputs, route))
        }
        Err("quit") => return,
        Err(status) => Record::skipped(status),
    };
    record.engine = inputs.context.engine;
    record.runtime_ms = ms(started.elapsed());
    log_record(&record);
}

fn log_record(record: &Record) {
    if let Ok(line) = serde_json::to_string(record) {
        log::info!("TAIL_SHADOW {line}");
    }
}

fn facts(inputs: &Inputs, route: Route) -> Facts {
    let capture = inputs.context.capture;
    Facts {
        post_roll_ms: capture.map_or(0, |c| c.post_roll_ms),
        post_roll_interrupted: capture.is_some_and(|c| c.post_roll_interrupted),
        recorder_post_roll_speech: capture.is_some_and(|c| c.post_roll_speech_detected),
        prep_ms: inputs.timings.prep_ms,
        release_to_decode_ms: inputs.timings.release_to_decode_ms,
        decode_ms: inputs.timings.decode_ms,
        route,
    }
}
