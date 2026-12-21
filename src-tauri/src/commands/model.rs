mod catalog;
mod downloads;
mod lifecycle;
mod stream;
mod vocabulary;

use super::engine_switch;

pub use catalog::{get_model_status, get_parakeet_vocabulary_status, set_cloud_stt_model};
#[allow(unused_imports)]
pub use catalog::{ModelStatusResponse, ParakeetVocabularyStatusResponse, UnifiedModelInfo};
pub use downloads::{cancel_download, download_model};
pub use lifecycle::{delete_model, list_downloaded_models, preload_model, verify_model};
#[allow(unused_imports)]
pub use stream::ActiveStreamCapabilities;
pub use stream::{
    activate_live_preview, download_eou_model, eou_model_status, get_active_stream_capabilities,
    get_model_load_state,
};
pub use vocabulary::download_parakeet_vocabulary_model;

#[allow(unused_imports)]
pub(crate) use downloads::download_error_class;
pub(crate) use downloads::is_model_operation_active;
#[cfg(test)]
pub(crate) use downloads::{clear_active_download, register_active_download};
