use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::tinyasr::engine;
use crate::tinyasr::splitter::{self, PauseSplitter, Speech, SplitEvent};

use super::input::Input;
use super::packs::{Decoder, LanguageId};
use super::take::TakeState;
use super::transcript::Transcript;
use super::worker::Worker;
use super::{log_switch, End, AUTO_MAX, LEAD, STEP};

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

pub(super) struct Live {
    raw: Raw,
    splitter: PauseSplitter,
    hold: Option<Hold>,
    pub(super) take: TakeState,
    /// The last samples fed to the current decoder, to seed a pause's replay.
    fed_tail: Vec<f32>,
    /// Reused splitter event buffer.
    events: Vec<SplitEvent>,
}

impl Live {
    pub(super) fn new(held: Vec<f32>, speech: Box<dyn Speech>) -> Self {
        Self {
            raw: Raw::new(held),
            splitter: PauseSplitter::new(speech),
            hold: None,
            take: TakeState::default(),
            fed_tail: Vec::new(),
            events: Vec::new(),
        }
    }
}

pub(super) enum SessionOutcome {
    Done,
    Switch {
        language: String,
        /// Audio from the pause onward, already heard by the splitter, to
        /// replay into the next pack.
        replay: Vec<f32>,
    },
}

impl Worker {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn stream_session(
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
