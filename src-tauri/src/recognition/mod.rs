pub(crate) mod audio_routing;
mod model_selection;
pub mod router;
pub mod router_v2;
mod whisper_small_wer;

pub use model_selection::{
    auto_select_model_if_needed, emit_recognition_availability,
    get_recognition_availability_snapshot, recognition_availability_snapshot,
    validate_selected_model, RecognitionAvailabilitySnapshot,
};
pub(crate) use model_selection::{
    current_machine, downloaded_local_models, filter_whisper_dictation_candidates, is_downloaded,
    recommend_for_settings, route_now, selected_model_error,
};
