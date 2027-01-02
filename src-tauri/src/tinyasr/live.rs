//! Live TinyASR: one streaming [`Session`] beside the recording, on its own
//! thread. Its words are the preview, and its finished text spares the take a
//! second decode at key-up. Anything that could leave the session with less
//! than the whole recording ends it without a final, and the take decodes its
//! WAV as if there had been no preview.

mod finals;
mod transcript;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};

use tinyasr::{Event, Options, Session};
use tokio::sync::oneshot;

use super::engine::{self, context_phrases, Detector, BEAM, DEFAULT_CONTEXT_SCORE};
use super::splitter::{self, PauseSplitter, Speech, SplitEvent};
use crate::audio::normalizer::peak_normalization_gain;
use crate::audio::resampler::StreamingResampler;
use crate::audio::stream_tap::{StreamTapFinal, StreamTapSink};
use crate::transcription::stream::TranscriptionStreamEvent;
use crate::writing::WritingSettings;
pub(crate) use finals::{Final, Finals, FINALS};
use transcript::Transcript;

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

type Emit = Arc<dyn Fn(TranscriptionStreamEvent) + Send + Sync>;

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

/// What the worker needs of a recognition session.
trait Decoder {
    fn push(&mut self, audio: &[f32]) -> Vec<Event>;
    fn finish(&mut self) -> Vec<Event>;
    /// The pack was unloaded: end now and let go of it.
    fn revoked(&self) -> bool;
    /// Token tripped when the loaded pack is unloaded.
    fn revocation(&self) -> Arc<AtomicBool>;
}

/// Language detection for a held stretch, lent beside the decoder.
trait LanguageId {
    /// The language when the splitter already measured at least 1 s of speech.
    fn lock_spoken(&self, heard: &[f32]) -> Result<Option<String>, &'static str>;
}

/// A session borrows its models, so it is lent to `stream` instead of returned.
type Stream<'a> = &'a mut dyn FnMut(&mut dyn Decoder, &mut dyn LanguageId, Vec<String>);

trait Recognizer: Send + 'static {
    /// The language of an `auto` take; `None` to hear more, which it may not
    /// answer once `last`.
    fn language(&mut self, heard: &[f32], last: bool) -> Result<Option<String>, &'static str>;
    /// Runs `stream` on a session, with the dictionary phrases it was given.
    fn open(&mut self, language: &str, stream: Stream<'_>) -> Result<(), &'static str>;
    /// Speech detector for pause-boundary switching; `None` when the take
    /// cannot switch languages (one candidate, or an explicit language).
    fn speech(&mut self) -> Option<Box<dyn Speech>>;
}

/// The installed packs, through the shared engine.
pub(crate) struct Packs {
    pub dir: PathBuf,
    /// Read on the worker: it may wait for the take's start app.
    pub vocabulary: Box<dyn Fn() -> WritingSettings + Send>,
    spoken_languages: Vec<String>,
    detector: Option<Detector>,
}

impl Packs {
    pub(crate) fn new(
        dir: PathBuf,
        spoken_languages: Vec<String>,
        vocabulary: impl Fn() -> WritingSettings + Send + 'static,
    ) -> Self {
        Self {
            dir,
            vocabulary: Box::new(vocabulary),
            spoken_languages,
            detector: None,
        }
    }
}

struct PackSession<'m> {
    session: Session<'m>,
    revoked: Arc<AtomicBool>,
}

impl Decoder for PackSession<'_> {
    fn push(&mut self, audio: &[f32]) -> Vec<Event> {
        self.session.push(audio)
    }
    fn finish(&mut self) -> Vec<Event> {
        self.session.finish()
    }
    fn revoked(&self) -> bool {
        self.revoked.load(Ordering::SeqCst)
    }
    fn revocation(&self) -> Arc<AtomicBool> {
        self.revoked.clone()
    }
}

struct PacksLid<'a> {
    detector: Option<&'a Detector>,
}

impl LanguageId for PacksLid<'_> {
    fn lock_spoken(&self, heard: &[f32]) -> Result<Option<String>, &'static str> {
        Ok(self.detector.and_then(|detector| detector.confident(heard)))
    }
}

impl Recognizer for Packs {
    fn language(&mut self, heard: &[f32], _last: bool) -> Result<Option<String>, &'static str> {
        if self.detector.is_none() {
            self.detector = Some(engine::lock().detector(&self.dir, &self.spoken_languages)?);
        }
        Ok(self
            .detector
            .as_ref()
            .and_then(|detector| detector.lock(heard)))
    }

    fn open(&mut self, language: &str, stream: Stream<'_>) -> Result<(), &'static str> {
        let loaded = engine::lock().load(&self.dir, language)?;
        let phrases = context_phrases(&(self.vocabulary)(), language);
        let options = Options {
            beam: BEAM,
            ..Options::default()
        };
        let mut session = Session::new(&loaded.models, language, options)
            .map_err(|_| "Unsupported TinyASR language")?;
        if !phrases.is_empty() {
            let phrases: Vec<&str> = phrases.iter().map(String::as_str).collect();
            session.set_context_phrases(&phrases, DEFAULT_CONTEXT_SCORE);
        }
        let revoked = loaded.revoked;
        let mut lid = PacksLid {
            detector: self.detector.as_ref(),
        };
        stream(&mut PackSession { session, revoked }, &mut lid, phrases);
        Ok(())
    }

    fn speech(&mut self) -> Option<Box<dyn Speech>> {
        if self.detector.is_none() {
            self.detector = engine::lock()
                .detector(&self.dir, &self.spoken_languages)
                .ok();
        }
        let vad = self.detector.as_ref()?.vad()?;
        Some(Box::new(splitter::Silero::new(vad)))
    }
}

/// What the recorder's sink and the worker share.
struct Shared {
    session_id: u64,
    /// Ends the work. The finals registry trips it too, when nobody waits for the text.
    stop: Arc<AtomicBool>,
    /// Ends the preview only. Held while publishing, so none follows a stop.
    closed: Mutex<bool>,
    revision: AtomicU64,
    /// At least one partial was sent to the pill, so abandonment must clear it.
    published: AtomicBool,
    /// A sentence is final. Until one is, finishing decodes the whole take once
    /// more: the batch decode does the same work and starts sooner.
    settled: AtomicBool,
    /// Messages sent and not yet taken by the worker.
    queued: AtomicUsize,
    emit: Emit,
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn close(&self) {
        *self.closed.lock().unwrap_or_else(PoisonError::into_inner) = true;
    }

    fn next_revision(&self) -> u64 {
        self.revision.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn publish(&self, committed: &str, tentative: &str) {
        let closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        if *closed || self.stopped() {
            return;
        }
        self.published.store(true, Ordering::SeqCst);
        (self.emit)(TranscriptionStreamEvent::Partial {
            session_id: self.session_id,
            revision: self.next_revision(),
            committed: committed.to_owned(),
            tentative: tentative.to_owned(),
        });
    }

    fn close_and_cancel(&self, only_if_published: bool) {
        let mut closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        if *closed {
            return;
        }
        *closed = true;
        if !only_if_published || self.published.swap(false, Ordering::SeqCst) {
            (self.emit)(TranscriptionStreamEvent::Cancelled {
                session_id: self.session_id,
                revision: self.next_revision(),
            });
        }
    }

    fn failed(&self, reason: &'static str) {
        log::warn!("TinyASR live session ended, the recording decides: {reason}");
        crate::commands::dictation_telemetry::preview_stream_failed(self.session_id);
        self.close_and_cancel(true);
    }
}

/// The recorder tap's end: it only copies and queues, and never waits.
pub(crate) struct LiveSink {
    audio: Option<SyncSender<Msg>>,
    pending: Vec<i16>,
    message: usize,
    shared: Arc<Shared>,
}

impl LiveSink {
    /// The session can no longer hear the whole recording.
    fn give_up(&mut self, reason: &'static str) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.audio = None;
        self.shared.failed(reason);
    }

    fn end(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.close();
        self.audio = None;
    }

    fn send(&mut self, msg: Msg) {
        let Some(audio) = &self.audio else { return };
        self.shared.queued.fetch_add(1, Ordering::SeqCst);
        match audio.try_send(msg) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => self.give_up("too far behind the recording"),
            // The worker ended by itself and has said why.
            Err(mpsc::TrySendError::Disconnected(_)) => self.end(),
        }
    }
}

impl StreamTapSink for LiveSink {
    fn send_frame(&mut self, samples: &[i16]) {
        if self.audio.is_none() {
            return;
        }
        self.pending.extend_from_slice(samples);
        if self.pending.len() >= self.message {
            let next = Vec::with_capacity(self.pending.capacity());
            let audio = std::mem::replace(&mut self.pending, next);
            self.send(Msg::Audio(audio));
        }
    }

    /// The text goes to [`FINALS`], so the tap never waits for a decode.
    fn finalize(&mut self, dropped_frames: u64) -> Option<StreamTapFinal> {
        self.shared.close();
        // Already over: the worker has ended or given up.
        self.audio.as_ref()?;
        if dropped_frames > 0 {
            self.give_up("the recorder dropped audio");
        } else if self.shared.queued.load(Ordering::SeqCst) > MAX_BEHIND {
            self.give_up("too far behind at the stop");
        } else if !self.shared.settled.load(Ordering::SeqCst) {
            self.end();
        } else {
            let rest = std::mem::take(&mut self.pending);
            if !rest.is_empty() {
                self.send(Msg::Audio(rest));
            }
            self.send(Msg::Finish);
            self.audio = None;
        }
        None
    }

    fn cancel(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.audio = None;
        self.shared.close_and_cancel(false);
    }
}

impl Drop for LiveSink {
    fn drop(&mut self) {
        // Still open: the recorder went away without an end.
        if self.audio.is_some() {
            self.end();
        }
    }
}

/// Starts the worker for one take; never blocks the caller. `requested` is the
/// language the take asks for, `auto` included.
pub(crate) fn open(
    session_id: u64,
    requested: &str,
    packs: Packs,
    format: (u32, u16),
    emit: Emit,
) -> Option<LiveSink> {
    let abandoned = crate::recording::take::abandoned;
    open_with(
        &FINALS, session_id, requested, packs, format, emit, abandoned,
    )
}

fn open_with(
    finals: &Finals,
    session_id: u64,
    requested: &str,
    recognizer: impl Recognizer,
    (sample_rate, channels): (u32, u16),
    emit: Emit,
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

/// The take's audio at 16 kHz mono, in order and complete, or an [`End`].
struct Input {
    audio: Receiver<Msg>,
    resampler: Option<StreamingResampler>,
    channels: usize,
    ended: bool,
    /// The loudest sample so far.
    peak: f32,
    shared: Arc<Shared>,
}

impl Input {
    /// `None` once the whole recording has been given out.
    fn next(&mut self) -> Result<Option<Vec<f32>>, End> {
        if self.ended {
            return Ok(None);
        }
        let msg = self.audio.recv().map_err(|_| End::Stopped)?;
        self.shared.queued.fetch_sub(1, Ordering::SeqCst);
        if self.shared.stopped() {
            return Err(End::Stopped);
        }
        let resampled = match (msg, self.resampler.take()) {
            (Msg::Audio(audio), None) => Ok(mono(&audio, self.channels)),
            (Msg::Audio(audio), Some(mut resampler)) => {
                let out = resampler.push(&mono(&audio, self.channels));
                self.resampler = Some(resampler);
                out
            }
            (Msg::Finish, resampler) => {
                self.ended = true;
                // The resampler still holds the last words' end.
                resampler.map_or(Ok(Vec::new()), StreamingResampler::finish)
            }
        };
        let mut audio = resampled.map_err(|_| End::Failed("cannot resample the audio"))?;
        self.level(&mut audio);
        if self.ended && self.peak < QUIETEST {
            return Err(End::Failed("too quiet"));
        }
        Ok(Some(audio))
    }

    /// The recording's own peak gain, as far as it is known by now. Without it
    /// the session misses words of a quiet speaker that the batch decode hears.
    fn level(&mut self, audio: &mut [f32]) {
        self.peak = audio.iter().fold(self.peak, |peak, x| peak.max(x.abs()));
        let gain = peak_normalization_gain(self.peak, true);
        for x in audio {
            *x = (*x * gain).clamp(-1.0, 1.0);
        }
    }
}

fn mono(samples: &[i16], channels: usize) -> Vec<f32> {
    samples
        .chunks(channels)
        .map(|f| f.iter().map(|s| f32::from(*s) / 32768.0).sum::<f32>() / f.len() as f32)
        .collect()
}

/// What one take accumulates across language stretches.
#[derive(Default)]
struct TakeState {
    /// Committed text shown to the pill, only ever appended.
    committed: String,
    /// Finalized stretch texts (rewritten or committed), joined.
    final_text: String,
    /// Voiced samples per language, for the take's reported language.
    speech: Vec<(String, usize)>,
    /// Dictionary phrases used per language (sorted), for `FINALS`.
    phrases: Vec<(String, Vec<String>)>,
    /// First loaded pack's revocation token; every pack in a take shares it.
    revoked: Option<Arc<AtomicBool>>,
    switches: usize,
    /// A switch happened; the next session's first visible text needs a space
    /// after the previous stretch to keep the preview readable.
    separator_pending: bool,
}

impl TakeState {
    fn add_speech(&mut self, language: &str, samples: usize) {
        if samples == 0 {
            return;
        }
        if let Some((_, total)) = self.speech.iter_mut().find(|(l, _)| l == language) {
            *total += samples;
        } else {
            self.speech.push((language.to_owned(), samples));
        }
    }
    fn dominant(&self, fallback: &str) -> String {
        self.speech
            .iter()
            .max_by_key(|(_, samples)| *samples)
            .map_or_else(|| fallback.to_owned(), |(language, _)| language.clone())
    }
    fn record_phrases(&mut self, language: &str, phrases: &[String]) {
        if self.phrases.iter().any(|(l, _)| l == language) {
            return;
        }
        let mut sorted = phrases.to_vec();
        sorted.sort();
        self.phrases.push((language.to_owned(), sorted));
    }
    /// Appends one space before the first text of a new session when the prior
    /// stretch did not end with whitespace and the new text does not start with
    /// it. Only ever appends, so committed text stays monotonic.
    fn separate(&mut self, next_starts_with_whitespace: bool) {
        if !self.separator_pending {
            return;
        }
        if !self.committed.is_empty() {
            let previous_ends_with_whitespace = self
                .committed
                .chars()
                .last()
                .is_some_and(char::is_whitespace);
            if !previous_ends_with_whitespace && !next_starts_with_whitespace {
                self.committed.push(' ');
            }
        }
        self.separator_pending = false;
    }
}

/// Audio held from a pause onward while the next stretch's language is decided.
struct Hold {
    /// Sample where the held audio starts (the pause's beginning).
    start: usize,
    /// Audio from the pause onward.
    audio: Vec<f32>,
    /// Leading samples already fed to the current decoder (the pause silence
    /// before it was confirmed); skipped when feeding back into the same session.
    already_fed: usize,
    /// Next voiced-sample count at which to check LID.
    next_check: usize,
}

/// Raw audio not yet seen by the splitter: the audio held back by `listen`
/// first, then the rest of the take, in 512-sample slices.
struct Raw {
    held: Vec<f32>,
    held_at: usize,
    chunk: Vec<f32>,
    chunk_at: usize,
    buf: Vec<f32>,
    eof: bool,
}

impl Raw {
    fn new(held: Vec<f32>) -> Self {
        Self {
            held,
            held_at: 0,
            chunk: Vec::new(),
            chunk_at: 0,
            buf: Vec::with_capacity(splitter::CHUNK),
            eof: false,
        }
    }

    fn next<'a>(&'a mut self, input: &mut Input) -> Result<Option<&'a [f32]>, End> {
        self.buf.clear();
        while self.buf.len() < splitter::CHUNK {
            if self.held_at < self.held.len() {
                let take = (splitter::CHUNK - self.buf.len()).min(self.held.len() - self.held_at);
                self.buf
                    .extend_from_slice(&self.held[self.held_at..self.held_at + take]);
                self.held_at += take;
                continue;
            }
            if self.chunk_at < self.chunk.len() {
                let take = (splitter::CHUNK - self.buf.len()).min(self.chunk.len() - self.chunk_at);
                self.buf
                    .extend_from_slice(&self.chunk[self.chunk_at..self.chunk_at + take]);
                self.chunk_at += take;
                continue;
            }
            if self.eof {
                break;
            }
            match input.next()? {
                Some(audio) => {
                    self.chunk = audio;
                    self.chunk_at = 0;
                }
                None => {
                    self.eof = true;
                    break;
                }
            }
        }
        if self.buf.is_empty() {
            Ok(None)
        } else {
            Ok(Some(&self.buf))
        }
    }
}

struct Live {
    raw: Raw,
    splitter: PauseSplitter,
    hold: Option<Hold>,
    take: TakeState,
    /// The last samples fed to the current decoder, to seed a pause's replay.
    fed_tail: Vec<f32>,
    /// Reused splitter event buffer.
    events: Vec<SplitEvent>,
}

enum SessionOutcome {
    Done,
    Switch {
        language: String,
        /// Audio from the pause onward, already heard by the splitter, to
        /// replay into the next pack.
        replay: Vec<f32>,
    },
}

struct Worker {
    input: Input,
    requested: String,
    shared: Arc<Shared>,
}

impl Worker {
    fn run(mut self, mut recognizer: impl Recognizer, done: oneshot::Sender<Final>) {
        match self.recognize(&mut recognizer) {
            // An empty text is not proof of silence: the batch decode decides.
            Ok(result) if result.text.is_empty() => {}
            Ok(result) => drop(done.send(result)),
            Err(End::Stopped) => {}
            Err(End::Failed(reason)) => self.shared.failed(reason),
        }
    }

    fn recognize(&mut self, recognizer: &mut impl Recognizer) -> Result<Final, End> {
        let (language, held) = if self.requested == "auto" {
            self.listen(recognizer)?
        } else {
            (self.requested.clone(), Vec::new())
        };
        let speech = if self.requested == "auto" {
            recognizer.speech()
        } else {
            None
        };
        match speech {
            None => self.recognize_single(recognizer, language, held),
            Some(speech) => self.recognize_multi(recognizer, language, held, speech),
        }
    }

    fn recognize_single(
        &mut self,
        recognizer: &mut impl Recognizer,
        language: String,
        held: Vec<f32>,
    ) -> Result<Final, End> {
        let mut result: Result<Final, End> = Err(End::Stopped);
        recognizer
            .open(&language, &mut |decoder, _lid, phrases| {
                let revoked = decoder.revocation();
                let mut sorted = phrases;
                sorted.sort();
                result = self.stream_single(decoder, &held).map(|text| Final {
                    text,
                    language: language.clone(),
                    phrases: vec![(language.clone(), sorted)],
                    revoked,
                });
            })
            .map_err(End::Failed)?;
        result
    }

    fn recognize_multi(
        &mut self,
        recognizer: &mut impl Recognizer,
        mut language: String,
        held: Vec<f32>,
        speech: Box<dyn Speech>,
    ) -> Result<Final, End> {
        let mut live = Live {
            raw: Raw::new(held),
            splitter: PauseSplitter::new(speech),
            hold: None,
            take: TakeState::default(),
            fed_tail: Vec::new(),
            events: Vec::new(),
        };
        let mut replay: Option<Vec<f32>> = None;
        loop {
            let mut result: Result<SessionOutcome, End> = Err(End::Stopped);
            let current = language.clone();
            recognizer
                .open(&current, &mut |decoder, lid, phrases| {
                    result = self.stream_session(
                        decoder,
                        lid,
                        &mut live,
                        &current,
                        phrases,
                        replay.take(),
                    );
                })
                .map_err(End::Failed)?;
            match result? {
                SessionOutcome::Done => break,
                SessionOutcome::Switch {
                    language: next,
                    replay: audio,
                } => {
                    language = next;
                    live.take.separator_pending = !live.take.committed.is_empty();
                    replay = Some(audio);
                }
            }
        }
        let dominant = live.take.dominant(&language);
        log::info!(
            "TinyASR live auto: language={dominant} switches={}",
            live.take.switches
        );
        Ok(Final {
            text: live.take.final_text.trim().to_owned(),
            language: dominant,
            phrases: live.take.phrases,
            revoked: live
                .take
                .revoked
                .unwrap_or_else(|| Arc::new(AtomicBool::new(false))),
        })
    }

    /// Holds the audio back until its language is known.
    fn listen(&mut self, recognizer: &mut impl Recognizer) -> Result<(String, Vec<f32>), End> {
        let mut held = Vec::new();
        let mut next_check = AUTO_MIN_SPEECH;
        loop {
            while held.len() >= next_check {
                let heard = &held[..next_check];
                let last = next_check >= AUTO_MAX;
                if let Some(language) = recognizer.language(heard, last).map_err(End::Failed)? {
                    log::info!(
                        "TinyASR auto lock: language={language} held_ms={}",
                        held.len() * 1000 / RATE
                    );
                    return Ok((language, held));
                }
                if last {
                    return Err(End::Failed("no language heard"));
                }
                next_check += AUTO_STEP;
            }
            match self.input.next()? {
                Some(audio) => held.extend(audio),
                // Stopped before the language was clear: not a failure.
                None => return Err(End::Stopped),
            }
        }
    }

    /// One language for the whole take (explicit language or a single candidate).
    fn stream_single(&mut self, decoder: &mut dyn Decoder, held: &[f32]) -> Result<String, End> {
        let mut transcript = Transcript::default();
        transcript.apply(decoder.push(&[0.0; LEAD]));
        for audio in held.chunks(STEP) {
            self.feed(decoder, &mut transcript, audio)?;
        }
        while let Some(audio) = self.input.next()? {
            self.feed(decoder, &mut transcript, &audio)?;
        }
        transcript.apply(decoder.finish());
        if self.shared.stopped() {
            return Err(End::Stopped);
        }
        if decoder.revoked() {
            return Err(End::Failed("the pack was unloaded"));
        }
        Ok(transcript.into_final())
    }

    fn feed(
        &self,
        decoder: &mut dyn Decoder,
        transcript: &mut Transcript,
        audio: &[f32],
    ) -> Result<(), End> {
        if self.shared.stopped() {
            return Err(End::Stopped);
        }
        if decoder.revoked() {
            return Err(End::Failed("the pack was unloaded"));
        }
        if transcript.apply(decoder.push(audio)) {
            let settled = !transcript.committed.is_empty();
            self.shared.settled.store(settled, Ordering::SeqCst);
            self.shared
                .publish(&transcript.committed, &transcript.tentative);
        }
        Ok(())
    }

    fn stream_session(
        &mut self,
        decoder: &mut dyn Decoder,
        lid: &mut dyn LanguageId,
        live: &mut Live,
        language: &str,
        phrases: Vec<String>,
        replay: Option<Vec<f32>>,
    ) -> Result<SessionOutcome, End> {
        let revoked = decoder.revocation();
        match &live.take.revoked {
            None => live.take.revoked = Some(revoked.clone()),
            Some(first) if !Arc::ptr_eq(first, &revoked) || revoked.load(Ordering::SeqCst) => {
                return Err(End::Failed("the pack was unloaded"));
            }
            Some(_) => {}
        }
        if revoked.load(Ordering::SeqCst) {
            return Err(End::Failed("the pack was unloaded"));
        }
        live.take.record_phrases(language, &phrases);

        let mut transcript = Transcript::default();
        let mut committed_len = 0usize;
        self.push_audio(
            decoder,
            &mut transcript,
            &mut committed_len,
            &mut live.take,
            &mut live.fed_tail,
            &[0.0; LEAD],
        )?;
        if let Some(replay) = replay {
            self.push_audio(
                decoder,
                &mut transcript,
                &mut committed_len,
                &mut live.take,
                &mut live.fed_tail,
                &replay,
            )?;
        }

        loop {
            if self.shared.stopped() {
                return Err(End::Stopped);
            }
            if decoder.revoked() {
                return Err(End::Failed("the pack was unloaded"));
            }
            let mut buf = [0.0f32; splitter::CHUNK];
            let n = match live.raw.next(&mut self.input)? {
                None => break,
                Some(slice) => {
                    let n = slice.len();
                    buf[..n].copy_from_slice(slice);
                    n
                }
            };
            if let Some(outcome) = self.process_chunk(
                decoder,
                lid,
                live,
                language,
                &mut transcript,
                &mut committed_len,
                &buf[..n],
            )? {
                return Ok(outcome);
            }
        }

        // End of audio: resolve any held stretch before finishing.
        if let Some(hold) = live.hold.take() {
            let locked = if live.splitter.current_speech() >= splitter::MIN_STRETCH_SPEECH {
                lid.lock_spoken(&hold.audio).map_err(End::Failed)?
            } else {
                None
            };
            if let Some(next) = locked.filter(|next| next != language) {
                let text = self.finish_session(
                    decoder,
                    &mut transcript,
                    &mut committed_len,
                    &mut live.take,
                )?;
                engine::join_text(&mut live.take.final_text, &text);
                live.take.switches += 1;
                log_switch(language, &next, live.take.switches);
                // The new session's end-of-audio counts this stretch's speech.
                return Ok(SessionOutcome::Switch {
                    language: next,
                    replay: hold.audio,
                });
            }
            let already_fed = hold.already_fed.min(hold.audio.len());
            self.push_audio(
                decoder,
                &mut transcript,
                &mut committed_len,
                &mut live.take,
                &mut live.fed_tail,
                &hold.audio[already_fed..],
            )?;
        }
        live.take
            .add_speech(language, live.splitter.current_speech());
        let text =
            self.finish_session(decoder, &mut transcript, &mut committed_len, &mut live.take)?;
        engine::join_text(&mut live.take.final_text, &text);
        Ok(SessionOutcome::Done)
    }

    #[allow(clippy::too_many_arguments)]
    fn process_chunk(
        &mut self,
        decoder: &mut dyn Decoder,
        lid: &mut dyn LanguageId,
        live: &mut Live,
        language: &str,
        transcript: &mut Transcript,
        committed_len: &mut usize,
        chunk: &[f32],
    ) -> Result<Option<SessionOutcome>, End> {
        if self.shared.stopped() {
            return Err(End::Stopped);
        }
        if decoder.revoked() {
            return Err(End::Failed("the pack was unloaded"));
        }

        // Append to an existing hold before the splitter sees this chunk, so an
        // `Ended` event can split the held stretch from the following pause.
        if let Some(hold) = live.hold.as_mut() {
            hold.audio.extend_from_slice(chunk);
        }

        live.events.clear();
        live.splitter.feed(chunk, &mut live.events);
        let pos = live.splitter.pos();
        let n = chunk.len();
        let event_count = live.events.len();
        let mut handled = false;

        for index in 0..event_count {
            let SplitEvent::Ended(stretch) = live.events[index] else {
                continue;
            };
            if let Some(mut hold) = live.hold.take() {
                // The held stretch ended at this pause.
                let split_at = stretch.end.saturating_sub(hold.start).min(hold.audio.len());
                let pause_audio = hold.audio.split_off(split_at);
                let stretch_audio = hold.audio;
                let locked = if stretch.speech >= splitter::MIN_STRETCH_SPEECH {
                    lid.lock_spoken(&stretch_audio).map_err(End::Failed)?
                } else {
                    None
                };
                if let Some(next) = locked.as_deref().filter(|next| *next != language) {
                    let text =
                        self.finish_session(decoder, transcript, committed_len, &mut live.take)?;
                    engine::join_text(&mut live.take.final_text, &text);
                    live.take.add_speech(next, stretch.speech);
                    live.take.switches += 1;
                    log_switch(language, next, live.take.switches);
                    live.hold = Some(Hold {
                        start: stretch.end,
                        audio: pause_audio,
                        already_fed: 0,
                        next_check: splitter::MIN_STRETCH_SPEECH,
                    });
                    return Ok(Some(SessionOutcome::Switch {
                        language: next.to_owned(),
                        replay: stretch_audio,
                    }));
                }
                live.take.add_speech(language, stretch.speech);
                let already_fed = hold.already_fed.min(stretch_audio.len());
                self.push_audio(
                    decoder,
                    transcript,
                    committed_len,
                    &mut live.take,
                    &mut live.fed_tail,
                    &stretch_audio[already_fed..],
                )?;
                // The pause is retained in the next hold, not fed now: it will
                // be replayed once the next stretch's language is known.
                live.hold = Some(Hold {
                    start: stretch.end,
                    audio: pause_audio,
                    already_fed: 0,
                    next_check: splitter::MIN_STRETCH_SPEECH,
                });
                handled = true;
            } else {
                // A pause just got confirmed: hold the next stretch, seeded
                // with the pause audio from `stretch.end` to now.
                live.take.add_speech(language, stretch.speech);
                let already = pos.saturating_sub(n).saturating_sub(stretch.end);
                let take = already.min(live.fed_tail.len());
                let mut audio = Vec::with_capacity(take + n);
                if take > 0 {
                    audio.extend_from_slice(&live.fed_tail[live.fed_tail.len() - take..]);
                }
                audio.extend_from_slice(chunk);
                live.hold = Some(Hold {
                    start: stretch.end,
                    audio,
                    already_fed: take,
                    next_check: splitter::MIN_STRETCH_SPEECH,
                });
                handled = true;
            }
        }
        if handled {
            return Ok(None);
        }

        let check = live.hold.as_ref().is_some_and(|hold| {
            !live.splitter.is_paused() && live.splitter.current_speech() >= hold.next_check
        });
        if check {
            let speech = live.splitter.current_speech();
            let locked = lid
                .lock_spoken(&live.hold.as_ref().expect("checked").audio)
                .map_err(End::Failed)?;
            match locked {
                Some(next) if next != language => {
                    let hold = live.hold.take().expect("checked");
                    let text =
                        self.finish_session(decoder, transcript, committed_len, &mut live.take)?;
                    engine::join_text(&mut live.take.final_text, &text);
                    live.take.switches += 1;
                    log_switch(language, &next, live.take.switches);
                    // The new session counts this stretch's speech when it ends.
                    return Ok(Some(SessionOutcome::Switch {
                        language: next,
                        replay: hold.audio,
                    }));
                }
                Some(_) => {
                    let hold = live.hold.take().expect("checked");
                    let already_fed = hold.already_fed.min(hold.audio.len());
                    self.push_audio(
                        decoder,
                        transcript,
                        committed_len,
                        &mut live.take,
                        &mut live.fed_tail,
                        &hold.audio[already_fed..],
                    )?;
                }
                None if speech >= AUTO_MAX => {
                    // Still unsure after 10 s of speech: stay on the current language.
                    let hold = live.hold.take().expect("checked");
                    let already_fed = hold.already_fed.min(hold.audio.len());
                    self.push_audio(
                        decoder,
                        transcript,
                        committed_len,
                        &mut live.take,
                        &mut live.fed_tail,
                        &hold.audio[already_fed..],
                    )?;
                }
                None => {
                    live.hold.as_mut().expect("checked").next_check += splitter::CHECK_STEP;
                }
            }
        } else if live.hold.is_none() {
            self.push_audio(
                decoder,
                transcript,
                committed_len,
                &mut live.take,
                &mut live.fed_tail,
                chunk,
            )?;
        }
        Ok(None)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_audio(
        &mut self,
        decoder: &mut dyn Decoder,
        transcript: &mut Transcript,
        committed_len: &mut usize,
        take: &mut TakeState,
        fed_tail: &mut Vec<f32>,
        audio: &[f32],
    ) -> Result<(), End> {
        const TAIL: usize = splitter::MIN_PAUSE + 2 * splitter::CHUNK;
        fed_tail.extend_from_slice(audio);
        if fed_tail.len() > TAIL {
            let drop = fed_tail.len() - TAIL;
            fed_tail.drain(..drop);
        }
        for chunk in audio.chunks(STEP) {
            if self.shared.stopped() {
                return Err(End::Stopped);
            }
            if decoder.revoked() {
                return Err(End::Failed("the pack was unloaded"));
            }
            let changed = transcript.apply(decoder.push(chunk));
            let new_len = transcript.committed.len();
            if new_len > *committed_len {
                let suffix = &transcript.committed[*committed_len..];
                take.separate(suffix.chars().next().is_some_and(char::is_whitespace));
                take.committed.push_str(suffix);
                *committed_len = new_len;
            }
            if changed {
                if !transcript.tentative.is_empty() {
                    take.separate(
                        transcript
                            .tentative
                            .chars()
                            .next()
                            .is_some_and(char::is_whitespace),
                    );
                }
                self.shared
                    .settled
                    .store(!take.committed.is_empty(), Ordering::SeqCst);
                self.shared.publish(&take.committed, &transcript.tentative);
            }
        }
        Ok(())
    }

    fn finish_session(
        &mut self,
        decoder: &mut dyn Decoder,
        transcript: &mut Transcript,
        committed_len: &mut usize,
        take: &mut TakeState,
    ) -> Result<String, End> {
        if self.shared.stopped() {
            return Err(End::Stopped);
        }
        if decoder.revoked() {
            return Err(End::Failed("the pack was unloaded"));
        }
        transcript.apply(decoder.finish());
        let new_len = transcript.committed.len();
        if new_len > *committed_len {
            let suffix = &transcript.committed[*committed_len..];
            take.separate(suffix.chars().next().is_some_and(char::is_whitespace));
            take.committed.push_str(suffix);
            *committed_len = new_len;
        }
        if self.shared.stopped() {
            return Err(End::Stopped);
        }
        if decoder.revoked() {
            return Err(End::Failed("the pack was unloaded"));
        }
        Ok(std::mem::take(transcript).into_final())
    }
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
