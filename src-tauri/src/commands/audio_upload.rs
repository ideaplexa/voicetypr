//! File and CLI recognition, diarization and writing. Only a kept retry owns a take.

#[path = "audio_upload/commands.rs"]
mod commands;
#[path = "audio_upload/diarization.rs"]
mod diarization;
#[path = "audio_upload/pipeline.rs"]
mod pipeline;
#[path = "audio_upload/tests.rs"]
mod tests;
#[path = "audio_upload/types.rs"]
mod types;

pub(crate) use commands::transcribe_audio_file_impl;
pub use commands::{transcribe_audio_file, transcribe_audio_file_for_cli};
pub use diarization::diarize_audio_file;
pub(crate) use pipeline::transcribe_upload_audio;
#[allow(unused_imports)]
pub(crate) use types::group_words_into_speaker_text;
#[allow(unused_imports)]
pub use types::{CliTranscriptionOptions, UploadDiarizationSegment, UploadTranscription};
