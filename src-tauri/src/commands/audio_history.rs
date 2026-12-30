//! Transcription history persistence and reconciliation, recording audio persistence,
//! and recording-file commands.

#[path = "audio_history/audio.rs"]
mod audio;
#[path = "audio_history/entries.rs"]
mod entries;
#[path = "audio_history/files.rs"]
mod files;
#[path = "audio_history/retranscription.rs"]
mod retranscription;
#[path = "audio_history/rows.rs"]
mod rows;

pub use entries::TranscriptionStatus;
pub use files::*;
pub use retranscription::*;
pub use rows::*;

pub(super) use audio::maybe_save_recording_if_current;
pub(crate) use audio::should_save_recording_audio;
#[cfg(test)]
pub(super) use entries::sync_retranscription_failure_metadata;
pub(crate) use entries::{
    is_duplicate_transcription, page_history_keys, reconcile_transcription_history_entry,
};
pub(super) use rows::save_failed_transcription_if_current;
#[cfg(test)]
pub(super) use rows::save_store_blocking;
pub(crate) use rows::{
    build_success_transcription_row, commit_history_row,
    save_transcription_with_recording_if_current,
};
