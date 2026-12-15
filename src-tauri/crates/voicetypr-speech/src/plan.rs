use std::time::Duration;

/// Frozen identity of the recognition work for one take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecognitionPlan {
    pub take_id: u64,
    pub generation: u64,
    pub engine_id: String,
    pub model_revision: String,
    pub language: Option<String>,
    pub vocab_revision: u64,
    pub audio_transform_id: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionMetrics {
    pub audio_duration: Duration,
    pub preparation: Duration,
    pub recognition: Duration,
}
