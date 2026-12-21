use crate::audio::{
    normalizer::{read_pre_gain_pcm, whisper_gain},
    resampler::StreamingResampler,
    stream_tap::{StreamTapFinal, StreamTapSink, StreamTapSinkFactory},
    vad_shadow,
};
use crate::recording::{queue::with_record, take};
use crate::transcription::{
    engine_priority::{EngineUse, ENGINE},
    engines::ActiveEngineSelection,
    request::{CancellationToken, QueueWait, TranscriptionRequest},
    TranscriptionJob, TranscriptionResult, TranscriptionSegment, TranscriptionSource,
    TranscriptionTask,
};
use crate::AppState;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
        mpsc, Arc, OnceLock, Weak,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, Runtime};
use tauri_plugin_store::StoreExt;
use tokio::sync::{oneshot, Mutex as AsyncMutex, RwLock as AsyncRwLock};

use super::{
    cache::TranscriberCache, languages, manager::WhisperManager, transcriber,
    transcriber::Transcriber,
};

mod capture;
mod finish;
pub(super) mod native;
mod overlap;
mod pcm;
mod telemetry;
#[cfg(test)]
mod tests;
mod types;
mod worker;

use capture::Sink;
use pcm::{update_hash, Pcm};
use types::{
    language, mode, use_window_local, Key, Mode, Output, Pending, Reason, SidecarKey, Signals,
    CHUNK_FRAMES, EAGER_WAIT, FEED_SECONDS, MAX_CAPTURE_RATE, NOT_REACHED, PARAKEET, STAGES, TICK,
    TURBO,
};
use worker::Worker;

#[cfg(test)]
use capture::{start, start_on_metal, supported_capture};
#[cfg(test)]
use finish::{delivered, join, settle, wait_with_budget};
#[cfg(test)]
use types::eligible;

pub(crate) use capture::sink_factory;
pub(crate) use finish::finish;
pub(crate) use telemetry::{pasted, post_roll, release_mark, released, retains_capture};
pub(crate) use types::{Take, OVERLAP_FLAG, STORE_FLAG};
