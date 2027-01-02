//! Live TinyASR: one streaming [`tinyasr::Session`] beside the recording, on its
//! own thread. Its words are the preview, and its finished text spares the take
//! a second decode at key-up. Anything that could leave the session with less
//! than the whole recording ends it without a final, and the take decodes its
//! WAV as if there had been no preview.

mod cross;
#[cfg(test)]
#[path = "live/cross_tests.rs"]
mod cross_tests;
mod finals;
mod input;
mod packs;
mod session;
mod shared;
mod take;
mod transcript;
mod worker;

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use super::splitter;
use crate::audio::resampler::StreamingResampler;
use crate::transcription::stream::TranscriptionStreamEvent;

pub(crate) use cross::{ParakeetChunk, ParakeetStream, ParakeetStreams};
pub(crate) use finals::{Final, Finals, FINALS};
use input::Input;
pub(crate) use packs::Packs;
use packs::Recognizer;
pub(crate) use shared::LiveSink;
use shared::Shared;
use worker::Worker;

const RATE: usize = 16_000;
/// Silence before the audio, as the batch decode has: it settles the speech
/// detector before a word said right at key-down.
const LEAD: usize = RATE / 5;
/// How much of a held-back prefix is recognised between two looks at the stop flag.
const STEP: usize = RATE / 10;
/// Audio waiting for the worker, in messages of 100 ms.
const QUEUE: usize = 300;
/// Audio still waiting at key-up that the batch decode is not worth beating.
const MAX_BEHIND: usize = 30;

/// A take whose loudest sample stays below this is the recording's to decide:
/// measured, the session then drops words the batch decode still hears.
const QUIETEST: f32 = 0.002;

/// An `auto` take is checked every 0.25 s from 1.0 s of speech, and keeps its
/// preview only if the language is known by the last check (10 s).
const AUTO_MIN_SPEECH: usize = splitter::MIN_STRETCH_SPEECH;
const AUTO_STEP: usize = splitter::CHECK_STEP;
const AUTO_MAX: usize = 10 * RATE;

pub(crate) type Emit = Arc<dyn Fn(TranscriptionStreamEvent) + Send + Sync>;
/// A quiet language notice for the pill: the code only, never text or audio.
pub(crate) type LanguageEmit = Arc<dyn Fn(&str) + Send + Sync>;

enum Msg {
    Audio(Vec<i16>),
    Finish,
}

/// Why a session gave no final.
#[derive(Debug, PartialEq)]
enum End {
    /// Cancelled, abandoned, or the recorder went away.
    Stopped,
    Failed(&'static str),
}

/// Starts the worker for one take; never blocks the caller. `requested` is the
/// language the take asks for, `auto` included.
pub(crate) fn open(
    session_id: u64,
    requested: &str,
    packs: Packs,
    format: (u32, u16),
    emit: Emit,
    language: LanguageEmit,
) -> Option<LiveSink> {
    let abandoned = crate::recording::take::abandoned;
    open_with(
        &FINALS, session_id, requested, packs, format, emit, language, abandoned,
    )
}

#[allow(clippy::too_many_arguments)]
fn open_with(
    finals: &Finals,
    session_id: u64,
    requested: &str,
    recognizer: impl Recognizer,
    (sample_rate, channels): (u32, u16),
    emit: Emit,
    language: LanguageEmit,
    abandoned: impl Fn(u64) -> bool,
) -> Option<LiveSink> {
    let resampler = if sample_rate as usize == RATE {
        None
    } else {
        match StreamingResampler::new(sample_rate as usize) {
            Ok(resampler) => Some(resampler),
            Err(error) => {
                log::warn!("TinyASR live resampler unavailable: {error}");
                return None;
            }
        }
    };
    let (audio, received) = mpsc::sync_channel(QUEUE);
    let stop = Arc::new(AtomicBool::new(false));
    let done = finals.register(session_id, requested, stop.clone(), abandoned);
    let shared = Arc::new(Shared {
        session_id,
        stop,
        closed: Mutex::new(false),
        revision: AtomicU64::new(0),
        published: AtomicBool::new(false),
        settled: AtomicBool::new(false),
        queued: AtomicUsize::new(0),
        emit,
    });
    let worker = Worker {
        input: Input {
            audio: received,
            resampler,
            channels: channels.max(1) as usize,
            ended: false,
            peak: 0.0,
            shared: shared.clone(),
        },
        requested: requested.to_owned(),
        language,
        shared: shared.clone(),
    };
    (shared.emit)(TranscriptionStreamEvent::Started {
        session_id,
        engine: "tinyasr".to_string(),
        revision: 0,
    });
    std::thread::Builder::new()
        .name("tinyasr-live".into())
        .spawn(move || worker.run(recognizer, done))
        .ok()?;
    let message = (sample_rate as usize / 10) * channels.max(1) as usize;
    Some(LiveSink {
        audio: Some(audio),
        pending: Vec::with_capacity(message * 2),
        message,
        shared,
    })
}

/// Opens the cross-engine (Parakeet + TinyASR) live worker for one take.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_cross(
    session_id: u64,
    requested: &str,
    plan: crate::recognition::audio_routing::AudioRoutingPlan,
    packs: Packs,
    parakeet: impl ParakeetStreams + 'static,
    format: (u32, u16),
    emit: Emit,
    language: LanguageEmit,
) -> Option<LiveSink> {
    let abandoned = crate::recording::take::abandoned;
    cross::open_cross(
        &FINALS, session_id, requested, plan, packs, parakeet, format, emit, language, abandoned,
    )
}

fn log_switch(from: &str, to: &str, switches: usize) {
    log::info!("TinyASR live language switch: from={from} to={to} switches={switches}");
}

#[cfg(test)]
#[path = "live/real_pack_tests.rs"]
mod real_pack_tests;
#[cfg(test)]
#[path = "live/tests.rs"]
mod tests;
