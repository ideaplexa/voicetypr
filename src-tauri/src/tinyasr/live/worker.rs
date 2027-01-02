use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::sync::oneshot;

use crate::tinyasr::splitter::Speech;

use super::input::Input;
use super::packs::{Decoder, Recognizer};
use super::session::{Live, SessionOutcome};
use super::shared::Shared;
use super::transcript::Transcript;
use super::Final;
use super::{End, LanguageEmit, AUTO_MAX, AUTO_MIN_SPEECH, AUTO_STEP, LEAD, RATE, STEP};

pub(super) struct Worker {
    pub(super) input: Input,
    pub(super) requested: String,
    pub(super) language: LanguageEmit,
    pub(super) shared: Arc<Shared>,
}

impl Worker {
    pub(super) fn run(mut self, mut recognizer: impl Recognizer, done: oneshot::Sender<Final>) {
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
        let mut live = Live::new(held, speech);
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
                    (self.language)(&next);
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
                    (self.language)(&language);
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
}
