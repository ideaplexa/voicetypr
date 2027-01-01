//! Live TinyASR: one streaming [`Session`] beside the recording, on its own
//! thread. Its words are the preview, and its finished text spares the take a
//! second decode at key-up. Anything that could leave the session with less
//! than the whole recording ends it without a final, and the take decodes its
//! WAV as if there had been no preview.

mod finals;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};

use tinyasr::{Event, Options, Session, Word};
use tokio::sync::oneshot;

use super::engine::{self, append_word, context_phrases, Detector, BEAM, DEFAULT_CONTEXT_SCORE};
use crate::audio::normalizer::peak_normalization_gain;
use crate::audio::resampler::StreamingResampler;
use crate::audio::stream_tap::{StreamTapFinal, StreamTapSink};
use crate::transcription::stream::TranscriptionStreamEvent;
use crate::writing::WritingSettings;
pub(crate) use finals::{Final, Finals, FINALS};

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

/// An `auto` take is checked every second, needs this much speech, and keeps
/// its preview only if the language is known by the last one.
const AUTO_STEP: usize = RATE;
const AUTO_SPEECH: usize = 2 * RATE;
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
}

/// A session borrows its models, so it is lent to `stream` instead of returned.
type Stream<'a> = &'a mut dyn FnMut(&mut dyn Decoder, Vec<String>);

trait Recognizer: Send + 'static {
    /// The language of an `auto` take; `None` to hear more, which it may not
    /// answer once `last`.
    fn language(&mut self, heard: &[f32], last: bool) -> Result<Option<String>, &'static str>;
    /// Runs `stream` on a session, with the dictionary phrases it was given.
    fn open(&mut self, language: &str, stream: Stream<'_>) -> Result<(), &'static str>;
}

/// The installed packs, through the shared engine.
pub(crate) struct Packs {
    pub dir: PathBuf,
    /// Read on the worker: it may wait for the take's start app.
    pub vocabulary: Box<dyn Fn() -> WritingSettings + Send>,
    detector: Option<Detector>,
}

impl Packs {
    pub(crate) fn new(
        dir: PathBuf,
        vocabulary: impl Fn() -> WritingSettings + Send + 'static,
    ) -> Self {
        Self {
            dir,
            vocabulary: Box::new(vocabulary),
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
}

impl Recognizer for Packs {
    fn language(&mut self, heard: &[f32], last: bool) -> Result<Option<String>, &'static str> {
        if self.detector.is_none() {
            self.detector = Some(engine::lock().detector(&self.dir)?);
        }
        let Some(detector) = &self.detector else {
            return Ok(None);
        };
        if let Some(only) = detector.only() {
            return Ok(Some(only.to_owned()));
        }
        if heard.is_empty() || detector.speech(heard) < AUTO_SPEECH {
            return Ok(None);
        }
        Ok(match detector.confident(heard) {
            None if last => Some(detector.choose(heard)),
            language => language,
        })
    }

    fn open(&mut self, language: &str, stream: Stream<'_>) -> Result<(), &'static str> {
        self.detector = None;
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
        stream(&mut PackSession { session, revoked }, phrases);
        Ok(())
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
        (self.emit)(TranscriptionStreamEvent::Partial {
            session_id: self.session_id,
            revision: self.next_revision(),
            committed: committed.to_owned(),
            tentative: tentative.to_owned(),
        });
    }

    fn failed(&self, reason: &'static str) {
        log::warn!("TinyASR live session ended, the recording decides: {reason}");
        crate::commands::dictation_telemetry::preview_stream_failed(self.session_id);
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
        self.end();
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
        self.end();
        (self.shared.emit)(TranscriptionStreamEvent::Cancelled {
            session_id: self.shared.session_id,
            revision: self.shared.next_revision(),
        });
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

/// The session's text. Committed words are only ever appended; everything the
/// session may still change is tentative and carries its own leading space.
#[derive(Default)]
struct Transcript {
    committed: String,
    tentative: String,
    /// The session's own rewrite of all committed words, for the final only.
    rewritten: Option<String>,
}

impl Transcript {
    /// Whether the preview changed.
    fn apply(&mut self, events: Vec<Event>) -> bool {
        let before = (self.committed.len(), self.tentative.clone());
        for event in events {
            match event {
                Event::Commit(words) => {
                    append(&mut self.committed, &words);
                    self.tentative.clear();
                }
                Event::Partial { open, tail } => {
                    let mut text = self.committed.clone();
                    append(&mut text, &open);
                    append(&mut text, &tail);
                    self.tentative = text.split_off(self.committed.len());
                }
                Event::Replace(words) => {
                    let mut text = String::new();
                    append(&mut text, &words);
                    self.rewritten = Some(text);
                }
                Event::Eou { .. } => {}
            }
        }
        before != (self.committed.len(), self.tentative.clone())
    }

    fn into_final(self) -> String {
        let text = self.rewritten.unwrap_or(self.committed);
        text.trim().to_owned()
    }
}

fn append(text: &mut String, words: &[Word]) {
    words.iter().for_each(|word| append_word(text, word));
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
        let mut result = Err(End::Stopped);
        recognizer
            .open(&language, &mut |decoder, phrases| {
                result = self.stream(decoder, &held).map(|text| Final {
                    text,
                    language: language.clone(),
                    phrases,
                });
            })
            .map_err(End::Failed)?;
        result
    }

    /// Holds the audio back until its language is known.
    fn listen(&mut self, recognizer: &mut impl Recognizer) -> Result<(String, Vec<f32>), End> {
        let mut held = Vec::new();
        let mut next_check = 0;
        loop {
            while held.len() >= next_check {
                let heard = &held[..next_check];
                let last = next_check >= AUTO_MAX;
                if let Some(language) = recognizer.language(heard, last).map_err(End::Failed)? {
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

    fn stream(&mut self, decoder: &mut dyn Decoder, held: &[f32]) -> Result<String, End> {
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
}

#[cfg(test)]
#[path = "live/real_pack_tests.rs"]
mod real_pack_tests;
#[cfg(test)]
#[path = "live/tests.rs"]
mod tests;
