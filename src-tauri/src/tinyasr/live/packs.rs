use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tinyasr::{Event, Options, Session};

use crate::tinyasr::engine::{
    self, context_phrases, Detector, LanguageLock, BEAM, DEFAULT_CONTEXT_SCORE,
};
use crate::tinyasr::splitter::{self, Speech};
use crate::writing::WritingSettings;

/// What the worker needs of a recognition session.
pub(super) trait Decoder {
    fn push(&mut self, audio: &[f32]) -> Vec<Event>;
    fn finish(&mut self) -> Vec<Event>;
    /// The pack was unloaded: end now and let go of it.
    fn revoked(&self) -> bool;
    /// Token tripped when the loaded pack is unloaded.
    fn revocation(&self) -> Arc<AtomicBool>;
}

/// Language detection for a held stretch, lent beside the decoder.
pub(super) trait LanguageId {
    /// The language when the splitter already measured at least 1 s of speech.
    fn lock_spoken(&self, heard: &[f32]) -> Result<Option<String>, &'static str>;
}

/// A session borrows its models, so it is lent to `stream` instead of returned.
pub(super) type Stream<'a> = &'a mut dyn FnMut(&mut dyn Decoder, &mut dyn LanguageId, Vec<String>);

pub(super) trait Recognizer: Send + 'static {
    /// The language of an `auto` take; `None` to hear more, which it may not
    /// answer once `last`.
    fn language(&mut self, heard: &[f32], last: bool) -> Result<Option<String>, &'static str>;
    /// Runs `stream` on a session, with the dictionary phrases it was given.
    fn open(&mut self, language: &str, stream: Stream<'_>) -> Result<(), &'static str>;
    /// Speech detector for pause-boundary switching; `None` when the take
    /// cannot switch languages (one candidate, or an explicit language).
    fn speech(&mut self) -> Option<Box<dyn Speech>>;
    /// The shared detector lock, for a cross-engine session.
    fn language_lock(&mut self) -> Result<Option<Arc<dyn LanguageLock>>, &'static str>;
    /// Dictionary phrases for `language`, for final validation.
    fn phrases(&mut self, language: &str) -> Vec<String>;
    /// Token tripped when the loaded TinyASR packs are unloaded.
    fn revocation(&mut self) -> Arc<AtomicBool>;
}

/// The installed packs, through the shared engine.
pub(crate) struct Packs {
    pub dir: PathBuf,
    /// Read on the worker: it may wait for the take's start app.
    pub vocabulary: Box<dyn Fn() -> WritingSettings + Send>,
    spoken_languages: Vec<String>,
    detector: Option<Arc<Detector>>,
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

    fn ensure_detector(&mut self) -> Result<(), &'static str> {
        if self.detector.is_none() {
            let detector = engine::lock().detector(&self.dir, &self.spoken_languages)?;
            self.detector = Some(Arc::new(detector));
        }
        Ok(())
    }

    fn lock(&self) -> Option<Arc<dyn LanguageLock>> {
        self.detector
            .clone()
            .map(|detector| detector as Arc<dyn LanguageLock>)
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

pub(super) struct SharedLid {
    pub(super) lock: Option<Arc<dyn LanguageLock>>,
}

impl LanguageId for SharedLid {
    fn lock_spoken(&self, heard: &[f32]) -> Result<Option<String>, &'static str> {
        match &self.lock {
            Some(lock) => lock.lock_spoken(heard),
            None => Ok(None),
        }
    }
}

impl Recognizer for Packs {
    fn language(&mut self, heard: &[f32], _last: bool) -> Result<Option<String>, &'static str> {
        self.ensure_detector()?;
        Ok(self
            .detector
            .as_ref()
            .and_then(|detector| detector.lock(heard)))
    }

    fn open(&mut self, language: &str, stream: Stream<'_>) -> Result<(), &'static str> {
        let lock = self.lock();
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
        let mut lid = SharedLid { lock };
        stream(&mut PackSession { session, revoked }, &mut lid, phrases);
        Ok(())
    }

    fn speech(&mut self) -> Option<Box<dyn Speech>> {
        self.ensure_detector().ok()?;
        let vad = self.detector.as_ref()?.vad()?;
        Some(Box::new(splitter::Silero::new(vad)))
    }

    fn language_lock(&mut self) -> Result<Option<Arc<dyn LanguageLock>>, &'static str> {
        self.ensure_detector()?;
        Ok(self.lock())
    }

    fn phrases(&mut self, language: &str) -> Vec<String> {
        context_phrases(&(self.vocabulary)(), language)
    }

    fn revocation(&mut self) -> Arc<AtomicBool> {
        engine::lock().revocation()
    }
}
