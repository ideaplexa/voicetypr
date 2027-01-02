use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;

use crate::parakeet::messages::ParakeetVocabularyTerm;
use crate::provider_capabilities::ProviderEngine;
use crate::transcription::{TranscriptionSource, TranscriptionTask};

#[derive(Debug, Clone)]
pub enum TranscriptionAudio {
    Path {
        path: PathBuf,
        format_hint: Option<AudioFormatHint>,
        cleanup: CleanupPolicy,
    },
    Bytes {
        bytes: Vec<u8>,
        format_hint: Option<AudioFormatHint>,
    },
    /// A desktop take with an identical, caller-owned History WAV.
    Normalized {
        capture: voicetypr_speech::SealedCapture,
        path: PathBuf,
    },
}

impl TranscriptionAudio {
    pub(crate) fn desktop(path: PathBuf, pcm: Option<voicetypr_speech::SealedCapture>) -> Self {
        match pcm {
            Some(capture) => Self::Normalized { capture, path },
            None => Self::Path {
                path,
                format_hint: Some(AudioFormatHint::Wav),
                cleanup: CleanupPolicy::CallerOwns,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioFormatHint {
    Wav,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupPolicy {
    CallerOwns,
    DeleteAfterAttempt,
    PreserveOnRetryableFailure,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineSelection {
    Explicit {
        engine: ProviderEngine,
        model: String,
    },
    /// Remote server inbound (Stage 4) snapshots its own shared engine/model.
    HostDefault,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimeoutPolicy {
    Interactive,
    Upload,
    Explicit(Duration),
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RequestTerm {
    pub text: String,
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RequestCorrection {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RequestContext {
    /// Explicit local CLI settings. Never part of the LAN or provider payload.
    #[serde(skip)]
    pub(crate) local_vocabulary: Option<Box<crate::writing::WritingSettings>>,
    pub terms: Vec<RequestTerm>,
    pub corrections: Vec<RequestCorrection>,
    pub max_bytes: u32,
}

impl RequestContext {
    /// Prunes context deterministically by input order until its JSON byte size is within
    /// `max_bytes`: trailing corrections are removed before trailing terms in each pass,
    /// with a size check after every removal. A `max_bytes` value of `0` disables pruning.
    /// If the cleared context still exceeds the cap, both vectors remain empty.
    pub fn prune_to(&mut self, max_bytes: u32) {
        if max_bytes == 0 || self.serialized_len() <= max_bytes {
            return;
        }

        loop {
            let mut removed = false;

            if self.corrections.pop().is_some() {
                removed = true;
                if self.serialized_len() <= max_bytes {
                    return;
                }
            }

            if self.terms.pop().is_some() {
                removed = true;
                if self.serialized_len() <= max_bytes {
                    return;
                }
            }

            if !removed {
                return;
            }
        }
    }

    fn serialized_len(&self) -> u32 {
        serde_json::to_vec(self)
            .expect("RequestContext serialization should not fail")
            .len() as u32
    }
}

/// Why a token was cancelled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelCause {
    UserDiscard,
    EngineTimeout,
}

/// Typed cancellation (replaces today's string-matched "Transcription cancelled").
/// Backed by Arc<AtomicBool> to match the existing `cancel_flag` closures, with
/// the cause beside it.
#[derive(Clone)]
pub struct CancellationToken {
    flag: Arc<AtomicBool>,
    cause: Arc<AtomicU8>,
    notify: Arc<Notify>,
    notify_capable: bool,
}

const USER_DISCARD: u8 = 1;
const ENGINE_TIMEOUT: u8 = 2;

impl Default for CancellationToken {
    fn default() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
            cause: Arc::new(AtomicU8::new(0)),
            notify: Arc::new(Notify::new()),
            notify_capable: true,
        }
    }
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn from_arc(flag: Arc<AtomicBool>) -> Self {
        Self {
            flag,
            cause: Arc::default(),
            notify: Arc::new(Notify::new()),
            notify_capable: false,
        }
    }

    /// A user discard: always the recorded cause, whatever came first.
    pub fn cancel(&self) {
        self.cause.store(USER_DISCARD, Ordering::SeqCst);
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// An engine deadline: aborts the engine, but a user discard that came
    /// first stays the cause.
    pub fn time_out(&self) {
        let _ = self
            .cause
            .compare_exchange(0, ENGINE_TIMEOUT, Ordering::SeqCst, Ordering::SeqCst);
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Completes once the token is cancelled, for racing work that is safe to
    /// drop (network IO). Uses a notify edge rather than polling so parent
    /// cancellation reaches cooperative abort hooks immediately.
    pub async fn cancelled(&self) {
        if !self.notify_capable {
            // Compatibility shim for tokens bridged onto an externally owned
            // atomic: that writer cannot edge this token's Notify.
            while !self.is_cancelled() {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            return;
        }
        if self.is_cancelled() {
            return;
        }
        let notified = self.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }

    pub fn cause(&self) -> Option<CancelCause> {
        if !self.is_cancelled() {
            return None;
        }
        Some(match self.cause.load(Ordering::SeqCst) {
            ENGINE_TIMEOUT => CancelCause::EngineTimeout,
            _ => CancelCause::UserDiscard,
        })
    }

    /// Inner flag for delegating to APIs that take `Option<Arc<AtomicBool>>`
    /// (e.g. the Parakeet manager).
    pub fn as_arc(&self) -> Arc<AtomicBool> {
        self.flag.clone()
    }
}

#[derive(Debug, Clone)]
pub struct TranscriptionRequest {
    pub source: TranscriptionSource,
    pub audio: TranscriptionAudio,
    pub engine: EngineSelection,
    pub spoken_language: Option<String>,
    /// Every language the user declared: cloud multi-language hints and TinyASR
    /// auto-LID candidates.
    pub spoken_languages: Vec<String>,
    pub task: TranscriptionTask,
    pub context: RequestContext,
    pub timeout: TimeoutPolicy,
    pub cancellation: CancellationToken,
    pub initial_prompt: Option<String>,
    pub parakeet_custom_vocabulary: Option<Vec<ParakeetVocabularyTerm>>,
    pub audio_ctx: Option<i32>,
    pub speed_mode_override: Option<bool>,
    pub queue_wait: QueueWait,
}

/// What the user sees while a request queues for a local engine another job
/// holds. Only a wait the user can see and cancel is left out of the budget.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum QueueWait {
    /// No cue and no cancel: the wait counts against the budget.
    #[default]
    Counted,
    /// A dictation: the pill says what it waits for and the take can be discarded.
    Take(u64),
    /// The Transcribe-a-file dialog: it shows Processing with Cancel.
    FileDialog,
}

impl std::fmt::Debug for CancellationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CancellationToken")
            .field(&self.is_cancelled())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_context() -> RequestContext {
        RequestContext {
            local_vocabulary: None,
            terms: vec![
                RequestTerm {
                    text: "alpha".to_string(),
                    aliases: vec!["a".to_string()],
                },
                RequestTerm {
                    text: "bravo".to_string(),
                    aliases: vec!["b".to_string()],
                },
            ],
            corrections: vec![
                RequestCorrection {
                    from: "teh".to_string(),
                    to: "the".to_string(),
                },
                RequestCorrection {
                    from: "recieve".to_string(),
                    to: "receive".to_string(),
                },
            ],
            max_bytes: 4096,
        }
    }

    fn serialized_len(context: &RequestContext) -> u32 {
        serde_json::to_vec(context).unwrap().len() as u32
    }

    #[test]
    fn local_scope_is_never_serialized_or_accepted_from_the_wire() {
        let mut context = sample_context();
        let mut wire = serde_json::to_value(&context).unwrap();
        let mut settings = crate::writing::WritingSettings::default();
        settings.vocabulary.context.app_name = Some("PrivateApp".into());
        context.local_vocabulary = Some(Box::new(settings));
        assert_eq!(serde_json::to_value(&context).unwrap(), wire);
        wire["local_vocabulary"] = serde_json::json!({"app_name":"PrivateApp"});
        assert_eq!(
            serde_json::from_value::<RequestContext>(wire).unwrap(),
            sample_context()
        );
    }

    #[test]
    fn constructs_transcription_request() {
        let request = TranscriptionRequest {
            source: TranscriptionSource::AudioBytes,
            audio: TranscriptionAudio::Bytes {
                bytes: vec![0, 1, 2, 3],
                format_hint: Some(AudioFormatHint::Wav),
            },
            engine: EngineSelection::Explicit {
                engine: ProviderEngine::Whisper,
                model: "base.en".to_string(),
            },
            spoken_language: Some("en".to_string()),
            spoken_languages: Vec::new(),
            task: TranscriptionTask::Transcribe,
            context: RequestContext::default(),
            timeout: TimeoutPolicy::Interactive,
            cancellation: CancellationToken::new(),
            initial_prompt: None,
            parakeet_custom_vocabulary: None,
            audio_ctx: None,
            speed_mode_override: None,
            queue_wait: QueueWait::Counted,
        };

        assert_eq!(request.source, TranscriptionSource::AudioBytes);
        assert_eq!(request.task, TranscriptionTask::Transcribe);
        assert!(!request.cancellation.is_cancelled());
        assert_eq!(request.audio_ctx, None);
        assert_eq!(request.speed_mode_override, None);
    }

    #[test]
    fn from_arc_shares_cancellation_state() {
        let flag = Arc::new(AtomicBool::new(false));
        let token = CancellationToken::from_arc(flag.clone());

        assert!(!token.is_cancelled());

        flag.store(true, Ordering::SeqCst);
        assert!(token.is_cancelled());

        let flag = Arc::new(AtomicBool::new(false));
        let token = CancellationToken::from_arc(flag.clone());

        token.cancel();
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn request_carries_initial_prompt() {
        let request = TranscriptionRequest {
            source: TranscriptionSource::AudioBytes,
            audio: TranscriptionAudio::Bytes {
                bytes: vec![0, 1, 2, 3],
                format_hint: Some(AudioFormatHint::Wav),
            },
            engine: EngineSelection::Explicit {
                engine: ProviderEngine::Whisper,
                model: "base.en".to_string(),
            },
            spoken_language: Some("en".to_string()),
            spoken_languages: Vec::new(),
            task: TranscriptionTask::Transcribe,
            context: RequestContext::default(),
            timeout: TimeoutPolicy::Interactive,
            cancellation: CancellationToken::new(),
            initial_prompt: Some("custom vocab".to_string()),
            parakeet_custom_vocabulary: None,
            audio_ctx: None,
            speed_mode_override: None,
            queue_wait: QueueWait::Counted,
        };

        assert_eq!(request.initial_prompt.as_deref(), Some("custom vocab"));
    }

    #[test]
    fn prune_to_leaves_fitting_context_unchanged() {
        let mut context = sample_context();
        let original = context.clone();
        context.prune_to(serialized_len(&context));
        assert_eq!(context, original);
    }

    #[test]
    fn prune_to_drops_trailing_entries_until_context_fits() {
        let mut context = sample_context();
        let mut expected = sample_context();
        expected.corrections.pop();
        expected.terms.pop();
        let cap = serialized_len(&expected);

        context.prune_to(cap);

        assert_eq!(context, expected);
        assert!(serialized_len(&context) <= cap);
    }

    #[test]
    fn prune_to_clears_all_entries_when_empty_context_is_still_over_cap() {
        let mut context = sample_context();
        context.prune_to(1);

        assert!(context.terms.is_empty());
        assert!(context.corrections.is_empty());
    }

    #[test]
    fn prune_to_zero_max_bytes_is_no_op() {
        let mut context = sample_context();
        let original = context.clone();
        context.prune_to(0);
        assert_eq!(context, original);
    }

    #[test]
    fn cancellation_token_defaults_and_clones_share_state() {
        let token = CancellationToken::default();
        assert!(!token.is_cancelled());

        let clone = token.clone();
        clone.cancel();

        assert!(token.is_cancelled());
        assert!(clone.is_cancelled());
    }
}
