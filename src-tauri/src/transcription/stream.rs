#![allow(dead_code)] // Inert slice for plans/037-stream-event-contract.md.

use serde::{Deserialize, Serialize};

use crate::provider_capabilities::ProviderEngine;

pub const TRANSCRIPTION_STREAM_EVENT: &str = "transcription-stream";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TranscriptionStreamEvent {
    Started {
        session_id: u64,
        engine: String,
        revision: u64,
    },
    Partial {
        session_id: u64,
        revision: u64,
        committed: String,
        tentative: String,
    },
    Final {
        session_id: u64,
        revision: u64,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transcript_language: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    Cancelled {
        session_id: u64,
        revision: u64,
    },
    Error {
        session_id: u64,
        revision: u64,
        error: String,
    },
}

impl TranscriptionStreamEvent {
    pub fn session_id(&self) -> u64 {
        match self {
            Self::Started { session_id, .. }
            | Self::Partial { session_id, .. }
            | Self::Final { session_id, .. }
            | Self::Cancelled { session_id, .. }
            | Self::Error { session_id, .. } => *session_id,
        }
    }

    pub fn revision(&self) -> u64 {
        match self {
            Self::Started { revision, .. }
            | Self::Partial { revision, .. }
            | Self::Final { revision, .. }
            | Self::Cancelled { revision, .. }
            | Self::Error { revision, .. } => *revision,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineStreamCapabilities {
    pub supports_streaming: bool,
    pub supports_committed_prefix: bool,
    pub supports_tentative_tail: bool,
    pub supports_endpointing: bool,
    pub final_only: bool,
}

impl EngineStreamCapabilities {
    pub const FINAL_ONLY: Self = Self {
        supports_streaming: false,
        supports_committed_prefix: false,
        supports_tentative_tail: false,
        supports_endpointing: false,
        final_only: true,
    };

    // Local Whisper streams via sliding-window decode-ahead (plan 032): a committed
    // prefix + tentative tail, no endpointing (no EOU). No model download required.
    pub const WHISPER: Self = Self {
        supports_streaming: true,
        supports_committed_prefix: true,
        supports_tentative_tail: true,
        supports_endpointing: false,
        final_only: false,
    };
    // Local Parakeet streams via the sidecar decode-ahead engine (plan 051): a
    // committed prefix + tentative tail on a ~1s cadence with pause-aligned commits,
    // no endpointing, no extra model download. Native EOU stays dormant until
    // upstream FluidAudio produces non-empty transcripts again (retested still
    // broken on 0.15.5, 2026-07-10; original evidence plans/042, 2026-07-02).
    pub const PARAKEET: Self = Self {
        supports_streaming: true,
        supports_committed_prefix: true,
        supports_tentative_tail: true,
        supports_endpointing: false,
        final_only: false,
    };
    // Soniox realtime WebSocket (plan 043): committed prefix + tentative tail + native
    // endpoint detection. Result-authoritative (plan 043b): WS-final is the pasted text,
    // REST-on-WAV runs only as fallback. No model download.
    pub const SONIOX: Self = Self {
        supports_streaming: true,
        supports_committed_prefix: true,
        supports_tentative_tail: true,
        supports_endpointing: true,
        final_only: false,
    };
    pub const OPENAI: Self = Self::FINAL_ONLY;
    // OpenAI Realtime and Gemini Live use manual turn boundaries.
    pub const MANUAL_LIVE: Self = Self {
        supports_streaming: true,
        supports_committed_prefix: true,
        supports_tentative_tail: true,
        supports_endpointing: false,
        final_only: false,
    };
    pub const GROQ: Self = Self::FINAL_ONLY;
    // Deepgram realtime WebSocket (plan 044): committed prefix + tentative tail +
    // native endpointing (speech_final). Result-authoritative: WS-final is the
    // pasted text, REST-on-WAV runs only as fallback. No model download.
    pub const DEEPGRAM: Self = Self {
        supports_streaming: true,
        supports_committed_prefix: true,
        supports_tentative_tail: true,
        supports_endpointing: true,
        final_only: false,
    };
    pub const COHERE: Self = Self::FINAL_ONLY;
    // Local Cohere Transcribe 2 Nano live preview: repeated whole-window decodes
    // produce only a tentative tail. There is deliberately no committed prefix and
    // no endpointing; the complete-WAV batch decode remains authoritative.
    pub const COHERE_NANO_PREVIEW: Self = Self {
        supports_streaming: true,
        supports_committed_prefix: false,
        supports_tentative_tail: true,
        supports_endpointing: false,
        final_only: false,
    };
    // Muse realtime WebSocket (Slice 10): endpointed turns become an append-only
    // committed prefix. Muse has no tentative token stream, so the tail stays empty.
    // Result-authoritative: WS-final is the pasted text, batch WAV upload is fallback.
    pub const MUSE: Self = Self {
        supports_streaming: true,
        supports_committed_prefix: true,
        supports_tentative_tail: false,
        supports_endpointing: true,
        final_only: false,
    };
    // AssemblyAI Universal Streaming v3: formatted end-of-turn updates become an
    // append-only committed prefix; in-progress turns form the tentative tail.
    pub const ASSEMBLYAI: Self = Self {
        supports_streaming: true,
        supports_committed_prefix: true,
        supports_tentative_tail: true,
        supports_endpointing: true,
        final_only: false,
    };
    /// A streaming session beside the recording: frozen sentences are committed,
    /// the sentence it still re-decodes is tentative.
    pub const TINYASR: Self = Self {
        supports_streaming: true,
        supports_committed_prefix: true,
        supports_tentative_tail: true,
        supports_endpointing: false,
        final_only: false,
    };
    /// Protocol support. A specific peer must also advertise it over pinned TLS.
    pub const REMOTE: Self = Self {
        supports_streaming: true,
        supports_committed_prefix: true,
        supports_tentative_tail: true,
        supports_endpointing: false,
        final_only: false,
    };

    pub fn for_engine(engine: ProviderEngine) -> Self {
        Self::for_platform(engine, std::env::consts::OS)
    }

    pub fn for_platform(engine: ProviderEngine, os: &str) -> Self {
        match engine {
            ProviderEngine::Whisper => Self::WHISPER,
            // The sidecar on macOS, ONNX decode-ahead on Windows (same shape).
            ProviderEngine::Parakeet if os == "macos" || os == "windows" => Self::PARAKEET,
            ProviderEngine::Parakeet => Self::FINAL_ONLY,
            ProviderEngine::TinyAsr => Self::TINYASR,
            // Soniox realtime streaming is result-authoritative (plan 043b): the WS
            // final is the pasted text; REST-on-WAV runs only as fallback.
            ProviderEngine::Soniox => Self::SONIOX,
            ProviderEngine::Openai => Self::OPENAI,
            ProviderEngine::Groq => Self::GROQ,
            ProviderEngine::Deepgram => Self::DEEPGRAM,
            ProviderEngine::Cohere => Self::COHERE,
            ProviderEngine::Gemini => Self::FINAL_ONLY,
            ProviderEngine::Muse => Self::MUSE,
            ProviderEngine::AssemblyAi => Self::ASSEMBLYAI,
            ProviderEngine::Remote => Self::REMOTE,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    Accept,
    StaleSession,
    StaleRevision,
    /// A terminal `Final`/`Cancelled` was already admitted; nothing may follow.
    /// Closes the residual race where a preview decode still in flight at stop emits
    /// a late same-session `Partial` after the pill has shown its final state.
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamSessionGate {
    active_session_id: u64,
    last_revision: Option<u64>,
    terminal: bool,
}

impl StreamSessionGate {
    pub fn new(active_session_id: u64) -> Self {
        Self {
            active_session_id,
            last_revision: None,
            terminal: false,
        }
    }

    pub fn from_current_recording_generation() -> Self {
        Self::new(crate::commands::audio::current_recording_generation())
    }

    pub fn active_session_id(&self) -> u64 {
        self.active_session_id
    }

    pub fn last_revision(&self) -> Option<u64> {
        self.last_revision
    }

    pub fn admit(&mut self, event: &TranscriptionStreamEvent) -> Admit {
        // Once a terminal event is admitted the session is closed: reject everything
        // after it (a late in-flight preview `Partial` must never land post-stop).
        if self.terminal {
            return Admit::Closed;
        }
        if event.session_id() != self.active_session_id {
            return Admit::StaleSession;
        }

        let revision = event.revision();
        if self
            .last_revision
            .is_some_and(|last_revision| revision <= last_revision)
        {
            return Admit::StaleRevision;
        }

        self.last_revision = Some(revision);
        // Final / Cancelled / Error all end the session — nothing may follow (a late
        // in-flight preview Partial must never land after any terminal event).
        if matches!(
            event,
            TranscriptionStreamEvent::Final { .. }
                | TranscriptionStreamEvent::Cancelled { .. }
                | TranscriptionStreamEvent::Error { .. }
        ) {
            self.terminal = true;
        }
        Admit::Accept
    }

    pub fn assert_committed_monotonic(prev_committed: &str, next_committed: &str) -> bool {
        next_committed
            .get(..prev_committed.len())
            .is_some_and(|prefix| prefix == prev_committed)
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
