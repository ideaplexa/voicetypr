mod model_selection;
pub mod router;
mod whisper_small_wer;

pub use model_selection::{
    auto_select_model_if_needed, emit_recognition_availability,
    get_recognition_availability_snapshot, recognition_availability_snapshot,
    validate_selected_model, RecognitionAvailabilitySnapshot,
};
pub(crate) use model_selection::{
    filter_whisper_dictation_candidates, is_downloaded, recommend_for_settings, route_now,
};
