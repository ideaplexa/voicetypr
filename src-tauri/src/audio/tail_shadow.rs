//! Tail shadow (VOIC-46, MOI-1654). For each take this measures, in numbers only:
//! - how long before the release the user last spoke;
//! - whether the post-roll held speech;
//! - how long preparation and the final decode took;
//! - what three ways of getting text sooner would have saved on this take. These are
//!   overlapping the final with the post-roll (step 1), ending the post-roll early
//!   over a grid of gap and floor values (step 2), and starting the final at a
//!   trailing pause (step 3);
//! - whether any of them would have dropped speech.
//!
//! Nothing here can change a take. The dictation path only notes timings in a table
//! keyed by generation, and only after the recorder's stop has returned. The work
//! runs on the VAD-shadow worker after delivery, under its exit lease, and reads the
//! raw WAV through the handle that worker already holds. It writes one `TAIL_SHADOW` log
//! line per take, with no audio, transcript, path or device name. It is off unless
//! the hidden `tail_shadow_enabled` store flag is set when a take starts.

mod load;
mod measure;
mod observe;
mod route;
mod timings;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

use super::recorder::CaptureAudioMetrics;
use super::{silero_vad, speech_evidence};

pub(crate) const STORE_FLAG: &str = "tail_shadow_enabled";

const RATE: usize = 16_000;
/// 20 ms level windows at 16 kHz.
const LEVEL_WINDOW: usize = 320;
/// Silero scores 32 ms windows at 16 kHz.
const SILERO_WINDOW: usize = 512;
/// A level window is quiet only when it is at least 24 dB below the take's
/// loudest window and also below an absolute ceiling (the no-speech floor);
/// anything else counts as speech.
const SPEECH_BELOW_PEAK: f32 = 0.063_095_73;
/// Digital silence (-80 dBFS) never counts as speech, even in a silent take.
const DIGITAL_SILENCE_RMS: f32 = 1e-4;
const SILERO_SPEECH: f32 = 0.5;
/// Step 2 needs every Silero window in its evidence span below this.
const SILERO_QUIET: f32 = 0.3;
/// Audio before the release scored with the tail, so the windows near the release
/// have at least a second of causal context.
const SILERO_CONTEXT: usize = 2 * RATE;
/// Step 3's trailing-pause detector fires after this much quiet.
const STEP3_PAUSE_MS: u64 = 400;
pub(super) const GAPS_MS: [u64; 3] = [150, 250, 400];
pub(super) const FLOORS_MS: [u64; 3] = [50, 100, 150];
const BUDGET: Duration = Duration::from_secs(2);
/// Takes whose result never arrives (cancelled before the engine) are dropped
/// oldest first.
const MAX_PENDING: usize = 8;

#[derive(Debug, Default)]
pub(super) struct Timings {
    generation: u64,
    microphone: Option<String>,
    released: Option<Instant>,
    prep_ms: Option<u64>,
    release_to_decode_ms: Option<u64>,
    decode_ms: Option<u64>,
}

static PENDING: Mutex<Vec<Timings>> = Mutex::new(Vec::new());

/// What the speech-evidence attempt knows when it settles.
pub(crate) struct Context {
    capture: Option<CaptureAudioMetrics>,
    gain: Option<f32>,
    engine: &'static str,
}

/// One armed take on its way to the worker.
pub(super) struct Inputs {
    timings: Timings,
    context: Context,
}

/// Mono 16 kHz audio of one take, the release index, and Silero probabilities for
/// the windows from `silero.0` to the end.
pub(super) struct Take<'a> {
    pub samples: &'a [f32],
    pub cut: usize,
    pub silero: Option<(usize, &'a [f32])>,
}

pub(super) struct Facts {
    pub post_roll_ms: u64,
    pub post_roll_interrupted: bool,
    pub recorder_post_roll_speech: bool,
    pub prep_ms: Option<u64>,
    pub release_to_decode_ms: Option<u64>,
    pub decode_ms: Option<u64>,
    pub route: Route,
}

/// Only macOS classifies its input route so far; elsewhere every take is `Unknown`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Route {
    BuiltIn,
    Usb,
    Bluetooth,
    /// PCI or Thunderbolt.
    OtherWired,
    OtherWireless,
    Virtual,
    Unknown,
}

#[derive(Debug, Serialize)]
pub(super) struct Step2Cell {
    gap_ms: u64,
    floor_ms: u64,
    end_early: bool,
    lost_speech: bool,
    saved_ms: u64,
}

#[derive(Debug, Serialize)]
pub(super) struct Record {
    status: &'static str,
    engine: &'static str,
    route_class: &'static str,
    take_ms: Option<u64>,
    post_roll_ms: Option<u64>,
    post_roll_audio_ms: Option<u64>,
    post_roll_interrupted: Option<bool>,
    /// Combined: the later of the level and Silero last speech before the release.
    last_speech_to_release_ms: Option<u64>,
    last_speech_to_release_level_ms: Option<u64>,
    last_speech_to_release_silero_ms: Option<u64>,
    post_roll_speech: Option<bool>,
    post_roll_speech_level: Option<bool>,
    post_roll_speech_silero: Option<bool>,
    post_roll_speech_recorder: Option<bool>,
    /// Audio before the release that Silero scored with the tail.
    silero_context_ms: Option<u64>,
    prep_ms: Option<u64>,
    release_to_decode_ms: Option<u64>,
    decode_ms: Option<u64>,
    step1_accept: Option<bool>,
    step1_saved_ms: Option<u64>,
    /// Delay a discarded speculation adds to the real final on an engine that
    /// cannot stop inside a run.
    step1_discard_delay_ms: Option<u64>,
    step2: Vec<Step2Cell>,
    step3_trigger_ms_before_release: Option<u64>,
    step3_saved_ms: Option<u64>,
    step3_false_triggers: Option<u64>,
    runtime_ms: u64,
}

pub(crate) use timings::{arm, decoded, note_microphone, prepared, released};

pub(super) use observe::{observe, skip};
pub(super) use timings::inputs;

#[cfg(test)]
use load::{load, Loaded};
#[cfg(test)]
pub(super) use measure::measure;
#[cfg(test)]
use measure::{ms_samples, samples_ms};
#[cfg(test)]
pub(super) use route::route_for_transport;
#[cfg(test)]
use timings::engine_class;

#[cfg(test)]
#[path = "tail_shadow_tests.rs"]
mod tests;
