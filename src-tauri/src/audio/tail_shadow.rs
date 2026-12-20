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

use std::io::{Read, Seek, SeekFrom};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

use super::recorder::CaptureAudioMetrics;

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

fn ms(duration: Duration) -> u64 {
    duration.as_millis().min(u128::from(u32::MAX)) as u64
}

fn with_take(generation: u64, note: impl FnOnce(&mut Timings)) {
    if let Ok(mut pending) = PENDING.lock() {
        if let Some(take) = pending.iter_mut().find(|t| t.generation == generation) {
            note(take);
        }
    }
}

/// Called at take start, only when the hidden flag is set.
pub(crate) fn arm(generation: u64) {
    if let Ok(mut pending) = PENDING.lock() {
        pending.retain(|t| t.generation != generation);
        if pending.len() >= MAX_PENDING {
            pending.remove(0);
        }
        pending.push(Timings {
            generation,
            ..Timings::default()
        });
    }
}

/// The selected input, kept in memory only to classify its route later.
pub(crate) fn note_microphone(generation: u64, microphone: Option<&str>) {
    with_take(generation, |t| t.microphone = microphone.map(str::to_owned));
}

/// Called after the recorder's stop has returned, with the instant the stop began.
pub(crate) fn released(generation: u64, stop_started: Instant) {
    with_take(generation, |t| t.released = Some(stop_started));
}

pub(crate) fn prepared(generation: u64, elapsed: Duration) {
    with_take(generation, |t| t.prep_ms = Some(ms(elapsed)));
}

pub(crate) fn decoded(generation: u64, decode_started: Instant) {
    with_take(generation, |t| {
        t.decode_ms = Some(ms(decode_started.elapsed()));
        t.release_to_decode_ms = t
            .released
            .map(|released| ms(decode_started.saturating_duration_since(released)));
    });
}

fn take(generation: u64) -> Option<Timings> {
    let mut pending = PENDING.lock().ok()?;
    let index = pending.iter().position(|t| t.generation == generation)?;
    Some(pending.remove(index))
}

/// What the speech-evidence attempt knows when it settles.
pub(crate) struct Context {
    capture: Option<CaptureAudioMetrics>,
    gain: Option<f32>,
    engine: &'static str,
}

impl Context {
    pub(crate) fn new(
        capture: Option<CaptureAudioMetrics>,
        gain: Option<f32>,
        engine: &str,
    ) -> Self {
        Self {
            capture,
            gain,
            engine: engine_class(engine),
        }
    }
}

fn engine_class(engine: &str) -> &'static str {
    match engine {
        "whisper" => "whisper",
        "parakeet" => "parakeet",
        "remote" => "remote",
        "none" => "none",
        _ => "cloud",
    }
}

/// One armed take on its way to the worker.
pub(super) struct Inputs {
    timings: Timings,
    context: Context,
}

/// `None` unless the take was armed at start.
pub(super) fn inputs(generation: u64, context: Context) -> Option<Inputs> {
    take(generation).map(|timings| Inputs { timings, context })
}

/// A take the worker could not read (busy slot, missing file) still leaves a line.
pub(super) fn skip(inputs: Inputs, status: &'static str) {
    let mut record = Record::skipped(status);
    record.engine = inputs.context.engine;
    log_record(&record);
}

/// Runs on the VAD-shadow worker after the take was delivered. `stopping` is
/// checked again right before the native Silero call; a quit drops the line.
pub(super) fn observe(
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

struct Loaded {
    samples: Vec<f32>,
    cut: usize,
    silero_start: usize,
    probabilities: Option<Vec<f32>>,
}

/// `score` returns Silero probabilities (`None` when the model cannot run) or an
/// error that ends the pass.
fn load(
    inputs: &Inputs,
    reader: &mut (impl Read + Seek),
    started: Instant,
    score: impl FnOnce(&[f32]) -> Result<Option<Vec<f32>>, &'static str>,
) -> Result<Loaded, &'static str> {
    let capture = inputs.context.capture.ok_or("no_capture")?;
    let release = capture.samples_at_post_roll_start.ok_or("no_release")?;
    let channels = u64::from(capture.channels.max(1));
    if release > capture.sample_count || capture.sample_rate == 0 {
        return Err("misaligned");
    }
    reader.seek(SeekFrom::Start(0)).map_err(|_| "unavailable")?;
    let (spec, frames) = {
        let wav = hound::WavReader::new(&mut *reader).map_err(|_| "unavailable")?;
        (wav.spec(), u64::from(wav.duration()))
    };
    // The WAV and the capture counters see the same callbacks; a dropped chunk
    // fails the recording, so any difference means the cut cannot be placed.
    if frames != capture.sample_count / channels
        || spec.sample_rate != capture.sample_rate
        || u64::from(spec.channels) != channels
    {
        return Err("misaligned");
    }
    reader.seek(SeekFrom::Start(0)).map_err(|_| "unavailable")?;
    let samples = super::silero_vad::read_mono_16k(&mut *reader, BUDGET)?;
    let cut = ((u128::from(release / channels) * RATE as u128) / u128::from(capture.sample_rate))
        .min(samples.len() as u128) as usize;
    if started.elapsed() >= BUDGET {
        return Err("budget");
    }
    let gain = inputs
        .context
        .gain
        .filter(|g| g.is_finite() && *g > 0.0)
        .unwrap_or(1.0);
    let silero_start = cut.saturating_sub(SILERO_CONTEXT);
    let scored: Vec<f32> = samples[silero_start..]
        .iter()
        .map(|s| (s * gain).clamp(-1.0, 1.0))
        .collect();
    let probabilities = if scored.is_empty() {
        None
    } else {
        score(&scored)?
    };
    if started.elapsed() >= BUDGET {
        return Err("budget");
    }
    Ok(Loaded {
        samples,
        cut,
        silero_start,
        probabilities,
    })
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

impl Route {
    const fn as_str(self) -> &'static str {
        match self {
            Self::BuiltIn => "builtin",
            Self::Usb => "usb",
            Self::Bluetooth => "bluetooth",
            Self::OtherWired => "other_wired",
            Self::OtherWireless => "other_wireless",
            Self::Virtual => "virtual",
            Self::Unknown => "unknown",
        }
    }

    /// Step 2 ends the post-roll early only on routes with a short, known capture latency.
    const fn short_latency(self) -> bool {
        matches!(self, Self::BuiltIn | Self::Usb | Self::OtherWired)
    }
}

/// CoreAudio `kAudioDevicePropertyTransportType` four-character codes.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn route_for_transport(transport: u32) -> Route {
    match &transport.to_be_bytes() {
        b"bltn" => Route::BuiltIn,
        b"usb " => Route::Usb,
        b"blue" | b"blea" => Route::Bluetooth,
        b"pci " | b"pcie" | b"thun" => Route::OtherWired,
        b"airp" | b"ccwl" => Route::OtherWireless,
        b"virt" | b"grup" | b"fgrp" => Route::Virtual,
        _ => Route::Unknown,
    }
}

#[cfg(target_os = "macos")]
fn route_class(microphone: Option<&str>) -> Route {
    use coreaudio_sys::{
        kAudioDevicePropertyDeviceNameCFString, kAudioDevicePropertyTransportType,
        kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDevices,
        kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject,
        AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectPropertyAddress,
        CFRelease, CFStringGetCString, CFStringRef,
    };
    const UTF8: u32 = 0x0800_0100;
    let address = |selector| AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let read_u32 = |object: u32, selector| -> Option<u32> {
        let mut value: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: a fixed-size property read into a local u32.
        let status = unsafe {
            AudioObjectGetPropertyData(
                object,
                &address(selector),
                0,
                std::ptr::null(),
                &mut size,
                &mut value as *mut u32 as *mut std::ffi::c_void,
            )
        };
        (status == 0).then_some(value)
    };
    let name_of = |device: u32| -> Option<String> {
        let mut name: CFStringRef = std::ptr::null();
        let mut size = std::mem::size_of::<CFStringRef>() as u32;
        // SAFETY: the property returns one retained CFString, released below.
        unsafe {
            let status = AudioObjectGetPropertyData(
                device,
                &address(kAudioDevicePropertyDeviceNameCFString),
                0,
                std::ptr::null(),
                &mut size,
                &mut name as *mut CFStringRef as *mut std::ffi::c_void,
            );
            if status != 0 || name.is_null() {
                return None;
            }
            let mut buffer = [0 as std::ffi::c_char; 512];
            let ok = CFStringGetCString(name, buffer.as_mut_ptr(), buffer.len() as _, UTF8);
            CFRelease(name as _);
            if ok == 0 {
                return None;
            }
            std::ffi::CStr::from_ptr(buffer.as_ptr())
                .to_str()
                .ok()
                .map(str::to_owned)
        }
    };
    let transport = |device: u32| {
        read_u32(device, kAudioDevicePropertyTransportType)
            .map_or(Route::Unknown, route_for_transport)
    };
    let Some(microphone) = microphone else {
        return read_u32(
            kAudioObjectSystemObject,
            kAudioHardwarePropertyDefaultInputDevice,
        )
        .map_or(Route::Unknown, transport);
    };
    let devices = {
        let devices_address = address(kAudioHardwarePropertyDevices);
        let mut size: u32 = 0;
        // SAFETY: size query for the system device list.
        if unsafe {
            AudioObjectGetPropertyDataSize(
                kAudioObjectSystemObject,
                &devices_address,
                0,
                std::ptr::null(),
                &mut size,
            )
        } != 0
        {
            return Route::Unknown;
        }
        let mut ids = vec![0u32; size as usize / std::mem::size_of::<u32>()];
        let mut size = (ids.len() * std::mem::size_of::<u32>()) as u32;
        // SAFETY: the buffer holds the size the system reported.
        if unsafe {
            AudioObjectGetPropertyData(
                kAudioObjectSystemObject,
                &devices_address,
                0,
                std::ptr::null(),
                &mut size,
                ids.as_mut_ptr() as *mut std::ffi::c_void,
            )
        } != 0
        {
            return Route::Unknown;
        }
        ids.truncate(size as usize / std::mem::size_of::<u32>());
        ids
    };
    let mut routes = devices
        .into_iter()
        .filter(|&device| name_of(device).as_deref() == Some(microphone))
        .map(transport);
    match routes.next() {
        Some(first) if routes.all(|route| route == first) => first,
        _ => Route::Unknown,
    }
}

#[cfg(not(target_os = "macos"))]
fn route_class(_microphone: Option<&str>) -> Route {
    Route::Unknown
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

impl Record {
    fn skipped(status: &'static str) -> Self {
        Self {
            status,
            engine: "none",
            route_class: Route::Unknown.as_str(),
            take_ms: None,
            post_roll_ms: None,
            post_roll_audio_ms: None,
            post_roll_interrupted: None,
            last_speech_to_release_ms: None,
            last_speech_to_release_level_ms: None,
            last_speech_to_release_silero_ms: None,
            post_roll_speech: None,
            post_roll_speech_level: None,
            post_roll_speech_silero: None,
            post_roll_speech_recorder: None,
            silero_context_ms: None,
            prep_ms: None,
            release_to_decode_ms: None,
            decode_ms: None,
            step1_accept: None,
            step1_saved_ms: None,
            step1_discard_delay_ms: None,
            step2: Vec::new(),
            step3_trigger_ms_before_release: None,
            step3_saved_ms: None,
            step3_false_triggers: None,
            runtime_ms: 0,
        }
    }
}

fn samples_ms(samples: usize) -> u64 {
    (samples as u64 * 1000) / RATE as u64
}

fn ms_samples(ms: u64) -> usize {
    (ms as usize).saturating_mul(RATE) / 1000
}

struct Windows {
    /// (start, end, speech-like) per 20 ms level window.
    level: Vec<(usize, usize, bool)>,
    /// (start, end, probability) per Silero window.
    silero: Option<Vec<(usize, usize, f32)>>,
}

impl Windows {
    fn new(take: &Take<'_>) -> Self {
        let rms: Vec<(usize, usize, f32)> = take
            .samples
            .chunks(LEVEL_WINDOW)
            .enumerate()
            .map(|(i, chunk)| {
                let energy = chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32;
                let start = i * LEVEL_WINDOW;
                (start, start + chunk.len(), energy.sqrt())
            })
            .collect();
        let peak = rms.iter().map(|w| w.2).fold(0.0_f32, f32::max);
        let threshold = (peak * SPEECH_BELOW_PEAK).clamp(
            DIGITAL_SILENCE_RMS,
            super::speech_evidence::NO_SPEECH_WINDOW_RMS_FLOOR,
        );
        let level = rms
            .into_iter()
            .map(|(start, end, rms)| (start, end, rms >= threshold))
            .collect();
        let silero = take.silero.map(|(offset, probabilities)| {
            probabilities
                .iter()
                .enumerate()
                .map(|(i, &p)| {
                    let start = offset + i * SILERO_WINDOW;
                    (start, (start + SILERO_WINDOW).min(take.samples.len()), p)
                })
                .filter(|w| w.0 < w.1)
                .collect()
        });
        Self { level, silero }
    }

    fn level_speech_in(&self, from: usize, to: usize) -> bool {
        self.level
            .iter()
            .any(|&(s, e, speech)| speech && s < to && e > from)
    }

    fn silero_speech_in(&self, from: usize, to: usize) -> Option<bool> {
        self.silero.as_ref().map(|w| {
            w.iter()
                .any(|&(s, e, p)| p >= SILERO_SPEECH && s < to && e > from)
        })
    }

    /// Positive quiet evidence: no speech-like level window, and Silero covers the
    /// span with every window below the quiet threshold.
    fn quiet(&self, from: usize, to: usize) -> bool {
        let Some(silero) = &self.silero else {
            return false;
        };
        let covered = silero.first().is_some_and(|w| w.0 <= from);
        covered
            && !self.level_speech_in(from, to)
            && silero
                .iter()
                .all(|&(s, e, p)| p < SILERO_QUIET || s >= to || e <= from)
    }

    fn last_level_speech_before(&self, cut: usize) -> Option<usize> {
        self.level
            .iter()
            .filter(|&&(s, _, speech)| speech && s < cut)
            .map(|&(_, e, _)| e.min(cut))
            .max()
    }

    fn last_silero_speech_before(&self, cut: usize) -> Option<usize> {
        self.silero
            .as_ref()?
            .iter()
            .filter(|&&(s, _, p)| p >= SILERO_SPEECH && s < cut)
            .map(|&(_, e, _)| e.min(cut))
            .max()
    }

    /// Pauses of at least step 3's length between speech-like level windows before
    /// the last speech: each would have started a speculation that later speech
    /// invalidated.
    fn internal_pauses(&self, cut: usize) -> u64 {
        let pause = ms_samples(STEP3_PAUSE_MS);
        let mut previous_end: Option<usize> = None;
        let mut pauses = 0;
        for &(start, end, _) in self.level.iter().filter(|w| w.2 && w.0 < cut) {
            if previous_end.is_some_and(|previous| start >= previous + pause) {
                pauses += 1;
            }
            previous_end = Some(end);
        }
        pauses
    }
}

pub(super) fn measure(take: &Take<'_>, facts: &Facts) -> Record {
    let windows = Windows::new(take);
    let end = take.samples.len();
    let cut = take.cut.min(end);
    let level_last = windows.last_level_speech_before(cut);
    let silero_last = windows.last_silero_speech_before(cut);
    let last = level_last.max(silero_last);
    let gap_ms = last.map(|l| samples_ms(cut - l));

    let level_tail = windows.level_speech_in(cut, end);
    let silero_tail = windows.silero_speech_in(cut, end);
    // Without Silero the tail cannot be proven quiet: count it as speech.
    let tail_speech = level_tail || silero_tail.unwrap_or(true) || facts.recorder_post_roll_speech;

    // An interrupted post-roll recorded less than the configured wait; the overlap
    // is the audio actually recorded after the release.
    let post_roll = facts.post_roll_ms.min(samples_ms(end - cut));
    let work = facts
        .decode_ms
        .map(|decode| decode + facts.prep_ms.unwrap_or(0));
    let step1_accept = !tail_speech;
    let step1_saved = work.map(|work| if step1_accept { work.min(post_roll) } else { 0 });
    let step1_discard_delay = work.map(|work| {
        if step1_accept {
            0
        } else {
            work.saturating_sub(post_roll)
        }
    });

    let mut step2 = Vec::with_capacity(GAPS_MS.len() * FLOORS_MS.len());
    for gap in GAPS_MS {
        for floor in FLOORS_MS {
            let evidence_from = cut.saturating_sub(ms_samples(gap));
            let evidence_to = (cut + ms_samples(floor)).min(end);
            // Rule (c), the recorder's 0.005 RMS veto, is applied causally: a level-quiet
            // span holds no window above 0.003 RMS, so the recorder cannot have fired
            // inside it. A flag set at the end of the post-roll therefore marks speech
            // after the floor, which ending early would have lost.
            let end_early = facts.route.short_latency()
                && floor < post_roll
                && cut >= ms_samples(gap)
                && cut + ms_samples(floor) <= end
                && windows.quiet(evidence_from, evidence_to);
            let rest_speech = windows.level_speech_in(evidence_to, end)
                || windows.silero_speech_in(evidence_to, end).unwrap_or(true)
                || facts.recorder_post_roll_speech;
            step2.push(Step2Cell {
                gap_ms: gap,
                floor_ms: floor,
                end_early,
                lost_speech: end_early && rest_speech,
                saved_ms: if end_early { post_roll - floor } else { 0 },
            });
        }
    }

    let step3_gap = gap_ms.filter(|&gap| step1_accept && gap >= STEP3_PAUSE_MS);
    let step3_saved = work.map(|work| match step3_gap {
        Some(gap) => work.min(post_roll + gap - STEP3_PAUSE_MS),
        None => step1_saved.unwrap_or(0),
    });

    Record {
        status: if take.silero.is_some() {
            "complete"
        } else {
            "complete_no_silero"
        },
        engine: "none",
        route_class: facts.route.as_str(),
        take_ms: Some(samples_ms(end)),
        post_roll_ms: Some(facts.post_roll_ms),
        post_roll_audio_ms: Some(samples_ms(end - cut)),
        post_roll_interrupted: Some(facts.post_roll_interrupted),
        last_speech_to_release_ms: gap_ms,
        last_speech_to_release_level_ms: level_last.map(|l| samples_ms(cut - l)),
        last_speech_to_release_silero_ms: silero_last.map(|l| samples_ms(cut - l)),
        post_roll_speech: Some(tail_speech),
        post_roll_speech_level: Some(level_tail),
        post_roll_speech_silero: silero_tail,
        post_roll_speech_recorder: Some(facts.recorder_post_roll_speech),
        silero_context_ms: take
            .silero
            .map(|(start, _)| samples_ms(cut.saturating_sub(start))),
        prep_ms: facts.prep_ms,
        release_to_decode_ms: facts.release_to_decode_ms,
        decode_ms: facts.decode_ms,
        step1_accept: Some(step1_accept),
        step1_saved_ms: step1_saved,
        step1_discard_delay_ms: step1_discard_delay,
        step2,
        step3_trigger_ms_before_release: step3_gap.map(|gap| gap - STEP3_PAUSE_MS),
        step3_saved_ms: step3_saved,
        step3_false_triggers: Some(windows.internal_pauses(last.unwrap_or(0))),
        runtime_ms: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POST_ROLL_MS: u64 = 250;

    /// Mono 16 kHz: a 220 Hz tone in each (from_ms, to_ms) span, silence elsewhere.
    fn audio(total_ms: u64, bursts: &[(u64, u64)]) -> Vec<f32> {
        (0..ms_samples(total_ms))
            .map(|i| {
                let t_ms = samples_ms(i);
                if bursts.iter().any(|&(a, b)| t_ms >= a && t_ms < b) {
                    0.3 * (i as f32 * 220.0 * std::f32::consts::TAU / RATE as f32).sin()
                } else {
                    0.0
                }
            })
            .collect()
    }

    /// Silero stand-in: 0.9 in windows that overlap a burst, 0.01 elsewhere.
    fn probabilities(start: usize, end: usize, bursts: &[(u64, u64)]) -> Vec<f32> {
        (start..end)
            .step_by(SILERO_WINDOW)
            .map(|s| {
                let e = s + SILERO_WINDOW;
                let speech = bursts
                    .iter()
                    .any(|&(a, b)| s < ms_samples(b) && e > ms_samples(a));
                if speech {
                    0.9
                } else {
                    0.01
                }
            })
            .collect()
    }

    fn facts(route: Route) -> Facts {
        Facts {
            post_roll_ms: POST_ROLL_MS,
            post_roll_interrupted: false,
            recorder_post_roll_speech: false,
            prep_ms: Some(50),
            release_to_decode_ms: Some(320),
            decode_ms: Some(600),
            route,
        }
    }

    /// A 1.5 s take released at 1250 ms with the given bursts.
    fn record(bursts: &[(u64, u64)], route: Route) -> Record {
        let samples = audio(1500, bursts);
        let cut = ms_samples(1250);
        let start = cut.saturating_sub(SILERO_CONTEXT);
        let probs = probabilities(start, samples.len(), bursts);
        let take = Take {
            samples: &samples,
            cut,
            silero: Some((start, &probs)),
        };
        measure(&take, &facts(route))
    }

    const KEYS: [&str; 26] = [
        "status",
        "engine",
        "route_class",
        "take_ms",
        "post_roll_ms",
        "post_roll_audio_ms",
        "post_roll_interrupted",
        "last_speech_to_release_ms",
        "last_speech_to_release_level_ms",
        "last_speech_to_release_silero_ms",
        "post_roll_speech",
        "post_roll_speech_level",
        "post_roll_speech_silero",
        "post_roll_speech_recorder",
        "silero_context_ms",
        "prep_ms",
        "release_to_decode_ms",
        "decode_ms",
        "step1_accept",
        "step1_saved_ms",
        "step1_discard_delay_ms",
        "step2",
        "step3_trigger_ms_before_release",
        "step3_saved_ms",
        "step3_false_triggers",
        "runtime_ms",
    ];

    fn assert_numbers_only(value: &serde_json::Value) {
        let object = value.as_object().expect("one JSON object");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        let mut expected = KEYS.to_vec();
        expected.sort_unstable();
        assert_eq!(keys, expected);
        let closed: [(&str, &[&str]); 3] = [
            (
                "status",
                &[
                    "complete",
                    "complete_no_silero",
                    "busy",
                    "unavailable",
                    "no_capture",
                    "no_release",
                    "misaligned",
                    "budget",
                    "empty",
                    "too_long",
                    "unsupported",
                ],
            ),
            (
                "engine",
                &["whisper", "parakeet", "cloud", "remote", "none"],
            ),
            (
                "route_class",
                &[
                    "builtin",
                    "usb",
                    "bluetooth",
                    "other_wired",
                    "other_wireless",
                    "virtual",
                    "unknown",
                ],
            ),
        ];
        for (key, leaf) in object {
            match leaf {
                serde_json::Value::String(s) => {
                    let allowed = closed
                        .iter()
                        .find(|(k, _)| k == key)
                        .unwrap_or_else(|| panic!("{key} holds a string"));
                    assert!(allowed.1.contains(&s.as_str()), "{key}={s}");
                }
                serde_json::Value::Array(cells) => {
                    assert_eq!(key, "step2");
                    for cell in cells {
                        let cell = cell.as_object().expect("step2 cell");
                        assert_eq!(cell.len(), 5);
                        assert!(cell.values().all(|v| v.is_u64() || v.is_boolean()));
                    }
                }
                other => assert!(
                    other.is_u64() || other.is_boolean() || other.is_null(),
                    "{key} is not a number"
                ),
            }
        }
    }

    #[test]
    fn shadow_counter_records_numbers_only() {
        let complete = record(&[(200, 1000)], Route::BuiltIn);
        let line = serde_json::to_value(&complete).unwrap();
        assert_numbers_only(&line);
        assert_eq!(line["step2"].as_array().unwrap().len(), 9);
        // Level windows are 20 ms, Silero's 32 ms: the window holding the burst's end
        // runs to 1024 ms, and the combined figure keeps the later, shorter gap.
        assert_eq!(line["last_speech_to_release_level_ms"], 250);
        assert_eq!(line["last_speech_to_release_silero_ms"], 226);
        assert_eq!(line["last_speech_to_release_ms"], 226);
        for status in ["busy", "misaligned", "no_release"] {
            assert_numbers_only(&serde_json::to_value(Record::skipped(status)).unwrap());
        }
        assert_eq!(engine_class("soniox"), "cloud");
        assert_eq!(engine_class("whisper"), "whisper");
    }

    #[test]
    fn shadow_counter_off_by_default_changes_nothing() {
        let generation = 0x7a11_0001;
        note_microphone(generation, Some("Mic"));
        released(generation, Instant::now());
        prepared(generation, Duration::from_millis(5));
        decoded(generation, Instant::now());
        assert!(inputs(generation, Context::new(None, None, "whisper")).is_none());
        assert!(PENDING
            .lock()
            .unwrap()
            .iter()
            .all(|t| t.generation != generation));

        let armed = 0x7a11_0002;
        arm(armed);
        prepared(armed, Duration::from_millis(5));
        let taken = inputs(armed, Context::new(None, None, "parakeet")).expect("armed take");
        assert_eq!(taken.timings.prep_ms, Some(5));
        assert!(inputs(armed, Context::new(None, None, "parakeet")).is_none());
    }

    #[test]
    fn shadow_tail_with_speech_marks_speculation_invalid() {
        // Speech runs into the post-roll: it starts 10 ms after the release.
        let tail = record(&[(200, 1000), (1260, 1460)], Route::BuiltIn);
        assert_eq!(tail.post_roll_speech, Some(true));
        assert_eq!(tail.step1_accept, Some(false));
        assert_eq!(tail.step1_saved_ms, Some(0));
        assert_eq!(tail.step3_saved_ms, Some(0));
        assert_eq!(tail.step3_trigger_ms_before_release, None);
        assert!(tail
            .step2
            .iter()
            .all(|c| !c.end_early && c.saved_ms == 0 && !c.lost_speech));
        // 50 ms preparation + 600 ms decode outlast the 250 ms post-roll.
        assert_eq!(tail.step1_discard_delay_ms, Some(400));

        // The recorder's own flag vetoes the speculation on its own.
        let samples = audio(1500, &[(200, 1000)]);
        let cut = ms_samples(1250);
        let probs = probabilities(0, samples.len(), &[(200, 1000)]);
        let take = Take {
            samples: &samples,
            cut,
            silero: Some((0, &probs)),
        };
        let mut vetoed = facts(Route::BuiltIn);
        vetoed.recorder_post_roll_speech = true;
        let vetoed = measure(&take, &vetoed);
        assert_eq!(vetoed.step1_accept, Some(false));
        assert_eq!(vetoed.step1_saved_ms, Some(0));

        // A quiet tail is accepted and saves the overlap.
        let quiet = record(&[(200, 1000)], Route::BuiltIn);
        assert_eq!(quiet.step1_accept, Some(true));
        assert_eq!(quiet.step1_saved_ms, Some(POST_ROLL_MS));
        assert_eq!(quiet.step1_discard_delay_ms, Some(0));
        // Last speech 250 ms before the release: no 400 ms pause, step 3 adds nothing.
        assert_eq!(quiet.step3_saved_ms, quiet.step1_saved_ms);

        // Speech that starts after a step-2 floor is counted as lost, not saved silently.
        let late = record(&[(200, 1000), (1420, 1490)], Route::BuiltIn);
        assert!(late
            .step2
            .iter()
            .filter(|c| c.end_early)
            .all(|c| c.lost_speech));
        assert!(late.step2.iter().any(|c| c.lost_speech));

        // Without a proven short-latency route the post-roll is never cut.
        let bluetooth = record(&[(200, 1000)], Route::Bluetooth);
        assert!(bluetooth.step2.iter().all(|c| !c.end_early));
    }

    #[test]
    fn shadow_never_touches_recorder_callback_or_stop_join() {
        for (name, source) in [
            ("recorder", include_str!("recorder.rs")),
            ("recorder_control", include_str!("recorder_control.rs")),
            ("recorder_metrics", include_str!("recorder_metrics.rs")),
            ("recorder_stream", include_str!("recorder_stream.rs")),
            ("recorder_writer", include_str!("recorder_writer.rs")),
        ] {
            let lower = source.to_lowercase();
            for forbidden in [
                "tail_shadow",
                "silero_vad",
                "vad_shadow",
                "eager_final",
                "overlap",
            ] {
                assert!(!lower.contains(forbidden), "{name} references {forbidden}");
            }
        }
        let recorder = include_str!("recorder.rs");
        let control = include_str!("recorder_control.rs");
        // The one recorder change is a read-only snapshot taken on the recorder
        // thread when post-roll begins, never in the callback.
        assert_eq!(
            recorder
                .matches("samples_at_post_roll_start.store(")
                .count(),
            0
        );
        assert_eq!(
            control.matches("samples_at_post_roll_start.store(").count(),
            1
        );
        // On the dictation path every hook runs after the recorder's stop returned.
        let audio = include_str!("../commands/audio_stop_exec/execution.rs");
        let stop = audio
            .find("recorder.stop_recording_with_post_roll(")
            .expect("stop call");
        let hooks: Vec<usize> = audio
            .match_indices("tail_shadow::")
            .map(|(i, _)| i)
            .collect();
        assert!(!hooks.is_empty());
        assert!(hooks.iter().all(|&i| i > stop));
    }

    fn tone(total_ms: u64, bursts: &[(u64, u64, f32)]) -> Vec<f32> {
        (0..ms_samples(total_ms))
            .map(|i| {
                let t_ms = samples_ms(i);
                bursts
                    .iter()
                    .find(|&&(a, b, _)| t_ms >= a && t_ms < b)
                    .map_or(0.0, |&(_, _, amp)| {
                        amp * (i as f32 * 220.0 * std::f32::consts::TAU / RATE as f32).sin()
                    })
            })
            .collect()
    }

    fn flagged_facts() -> Facts {
        let mut flagged = facts(Route::BuiltIn);
        flagged.recorder_post_roll_speech = true;
        flagged
    }

    fn measure_with(samples: &[f32], cut_ms: u64, probs: &[f32], facts: &Facts) -> Record {
        let take = Take {
            samples,
            cut: ms_samples(cut_ms),
            silero: Some((0, probs)),
        };
        measure(&take, facts)
    }

    #[test]
    fn step2_grid_ends_early_only_on_positive_quiet() {
        // Last speech 226 ms before the release: only the 150 ms gap qualifies.
        let quiet = record(&[(200, 1000)], Route::BuiltIn);
        let saved: Vec<(u64, u64, bool, bool, u64)> = quiet
            .step2
            .iter()
            .map(|c| (c.gap_ms, c.floor_ms, c.end_early, c.lost_speech, c.saved_ms))
            .collect();
        assert_eq!(
            saved,
            vec![
                (150, 50, true, false, 200),
                (150, 100, true, false, 150),
                (150, 150, true, false, 100),
                (250, 50, false, false, 0),
                (250, 100, false, false, 0),
                (250, 150, false, false, 0),
                (400, 50, false, false, 0),
                (400, 100, false, false, 0),
                (400, 150, false, false, 0),
            ]
        );

        // A word after the floor that only the recorder's gate saw: the decision
        // at the floor could not know it, so the cells still end early and the
        // word is counted as lost.
        let samples = audio(1500, &[(200, 1000)]);
        let probs = probabilities(0, samples.len(), &[(200, 1000)]);
        let mut flagged = facts(Route::BuiltIn);
        flagged.recorder_post_roll_speech = true;
        let flagged = measure_with(&samples, 1250, &probs, &flagged);
        let cells: Vec<(bool, bool)> = flagged
            .step2
            .iter()
            .take(3)
            .map(|c| (c.end_early, c.lost_speech))
            .collect();
        assert_eq!(cells, vec![(true, true); 3]);
        assert_eq!(flagged.step1_accept, Some(false));

        // A loud word starting 70 ms after the release, with the recorder flag
        // set: the 50 ms floor ends early and loses it; the longer floors see it.
        let late = audio(1500, &[(200, 1000), (1320, 1400)]);
        let probs = probabilities(0, late.len(), &[(200, 1000), (1320, 1400)]);
        let late = measure_with(&late, 1250, &probs, &flagged_facts());
        let g150: Vec<(bool, bool, u64)> = late
            .step2
            .iter()
            .take(3)
            .map(|c| (c.end_early, c.lost_speech, c.saved_ms))
            .collect();
        assert_eq!(
            g150,
            vec![(true, true, 200), (false, false, 0), (false, false, 0)]
        );

        // Silero between 0.3 and 0.5 is not speech but not quiet either.
        let mut unsure = probabilities(0, samples.len(), &[(200, 1000)]);
        // Windows 34-41 cover 1088-1344 ms, around the release at 1250 ms.
        unsure[34..42].fill(0.4);
        let unsure = measure_with(&samples, 1250, &unsure, &facts(Route::BuiltIn));
        assert_eq!(unsure.step1_accept, Some(true));
        assert!(unsure.step2.iter().all(|c| !c.end_early));

        // A soft word in the tail, more than 24 dB below the peak (28.5 dB) but
        // above the absolute ceiling, is speech.
        let soft = tone(1500, &[(200, 1000, 0.3), (1300, 1400, 0.0113)]);
        let probs = probabilities(0, soft.len(), &[(200, 1000)]);
        let soft = measure_with(&soft, 1250, &probs, &facts(Route::BuiltIn));
        assert_eq!(soft.post_roll_speech_level, Some(true));
        assert_eq!(soft.step1_accept, Some(false));
        assert!(soft
            .step2
            .iter()
            .filter(|c| c.end_early)
            .all(|c| c.lost_speech));
    }

    #[test]
    fn interrupted_post_roll_saves_only_the_audio_recorded() {
        // 60 ms of audio after the release, against a 250 ms configured wait.
        let samples = audio(1310, &[(200, 1000)]);
        let probs = probabilities(0, samples.len(), &[(200, 1000)]);
        let mut interrupted = facts(Route::BuiltIn);
        interrupted.post_roll_interrupted = true;
        let record = measure_with(&samples, 1250, &probs, &interrupted);
        assert_eq!(record.post_roll_ms, Some(POST_ROLL_MS));
        assert_eq!(record.post_roll_audio_ms, Some(60));
        assert_eq!(record.step1_saved_ms, Some(60));
        assert_eq!(record.step3_saved_ms, Some(60));
        let cells: Vec<u64> = record.step2.iter().map(|c| c.saved_ms).collect();
        assert_eq!(cells, vec![10, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn step3_triggers_at_a_long_pause_and_counts_false_starts() {
        let long_pause = record(&[(100, 350)], Route::BuiltIn);
        let gap = long_pause.last_speech_to_release_ms.unwrap();
        assert!((890..=900).contains(&gap), "gap {gap}");
        assert_eq!(long_pause.step3_trigger_ms_before_release, Some(gap - 400));
        // Work (650 ms) is the limit, not post-roll + gap - 400.
        assert_eq!(long_pause.step3_saved_ms, Some(650));
        assert_eq!(long_pause.step1_saved_ms, Some(POST_ROLL_MS));

        let two = record(&[(100, 300), (900, 1000)], Route::BuiltIn);
        assert_eq!(two.step3_false_triggers, Some(1));
        assert_eq!(two.step3_trigger_ms_before_release, None);
    }

    #[test]
    fn missing_silero_is_its_own_status() {
        let samples = audio(1500, &[(200, 1000)]);
        let take = Take {
            samples: &samples,
            cut: ms_samples(1250),
            silero: None,
        };
        let record = measure(&take, &facts(Route::BuiltIn));
        assert_eq!(record.status, "complete_no_silero");
        assert_eq!(record.step1_accept, Some(false));
        assert!(record.step2.iter().all(|c| !c.end_early));
    }

    fn capture(frames: u64, channels: u16, release_frames: Option<u64>) -> CaptureAudioMetrics {
        CaptureAudioMetrics {
            sample_count: frames * u64::from(channels),
            start_to_first_audio_ms: None,
            duration_ms: frames * 1000 / 48_000,
            rms: 0.0,
            peak: 0.0,
            max_window_rms: 0.0,
            ms_above_rms_floor: 0,
            windows_above_rms_floor: 0,
            sample_rate: 48_000,
            channels,
            speech_detected: true,
            post_roll_ms: POST_ROLL_MS,
            post_roll_interrupted: false,
            post_roll_speech_detected: false,
            samples_at_post_roll_start: release_frames.map(|f| f * u64::from(channels)),
        }
    }

    fn stereo_wav(frames: u32) -> std::io::Cursor<Vec<u8>> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::new(&mut cursor, spec).unwrap();
        for i in 0..frames {
            let s = ((i as f32 * 0.05).sin() * 8_000.0) as i16;
            writer.write_sample(s).unwrap();
            writer.write_sample(s).unwrap();
        }
        writer.finalize().unwrap();
        cursor
    }

    fn load_with(
        capture: Option<CaptureAudioMetrics>,
        wav: &mut std::io::Cursor<Vec<u8>>,
    ) -> Result<Loaded, &'static str> {
        let inputs = Inputs {
            timings: Timings::default(),
            context: Context::new(capture, None, "whisper"),
        };
        load(&inputs, wav, Instant::now(), |s| {
            Ok(Some(vec![0.01; s.len().div_ceil(SILERO_WINDOW)]))
        })
    }

    #[test]
    fn load_places_the_cut_from_interleaved_counts() {
        // 1.5 s of stereo 48 kHz, released at 1.25 s.
        let mut wav = stereo_wav(72_000);
        let loaded = load_with(Some(capture(72_000, 2, Some(60_000))), &mut wav).unwrap();
        assert_eq!(loaded.cut, ms_samples(1250));
        assert_eq!(loaded.silero_start, 0);
        assert!(loaded.samples.len().abs_diff(ms_samples(1500)) <= 16);
        assert_eq!(
            loaded.probabilities.as_ref().map(Vec::len),
            Some(loaded.samples.len().div_ceil(SILERO_WINDOW))
        );

        let mut wav = stereo_wav(72_000);
        assert_eq!(
            load_with(Some(capture(72_001, 2, Some(60_000))), &mut wav).err(),
            Some("misaligned")
        );
        let mut wav = stereo_wav(72_000);
        assert_eq!(
            load_with(Some(capture(72_000, 1, Some(60_000))), &mut wav).err(),
            Some("misaligned")
        );
        let mut wav = stereo_wav(72_000);
        assert_eq!(
            load_with(Some(capture(72_000, 2, None)), &mut wav).err(),
            Some("no_release")
        );
        let mut wav = stereo_wav(72_000);
        assert_eq!(load_with(None, &mut wav).err(), Some("no_capture"));

        let inputs = Inputs {
            timings: Timings::default(),
            context: Context::new(Some(capture(72_000, 2, Some(60_000))), None, "whisper"),
        };
        let mut wav = stereo_wav(72_000);
        assert_eq!(
            load(&inputs, &mut wav, Instant::now(), |_| Err("quit")).err(),
            Some("quit")
        );
    }

    #[test]
    fn transport_codes_map_to_route_classes() {
        let code = |c: &[u8; 4]| u32::from_be_bytes(*c);
        assert_eq!(route_for_transport(code(b"bltn")), Route::BuiltIn);
        assert_eq!(route_for_transport(code(b"usb ")), Route::Usb);
        assert_eq!(route_for_transport(code(b"blue")), Route::Bluetooth);
        assert_eq!(route_for_transport(code(b"blea")), Route::Bluetooth);
        assert_eq!(route_for_transport(code(b"grup")), Route::Virtual);
        assert_eq!(route_for_transport(code(b"pci ")), Route::OtherWired);
        assert_eq!(route_for_transport(code(b"thun")), Route::OtherWired);
        for long_or_unknown in [b"1394", b"hdmi", b"dprt", b"eavb", b"ccwd"] {
            assert_eq!(route_for_transport(code(long_or_unknown)), Route::Unknown);
        }
        assert!(Route::OtherWired.short_latency());
        assert_eq!(route_for_transport(0), Route::Unknown);
        assert!(!Route::Bluetooth.short_latency());
        assert!(Route::BuiltIn.short_latency());
    }
}
