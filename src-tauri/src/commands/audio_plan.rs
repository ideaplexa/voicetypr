//! Key-down front-door audio routing plan construction and storage.

use super::*;
use crate::recognition::audio_routing::{plan_for_take, AudioRoutingPlan};
use crate::recording::take::TakeId;

fn installed_packs<R: RecordingRuntime>(
    app: &AppHandle<R>,
    config: &RecordingConfig,
) -> Vec<&'static crate::tinyasr::catalog::Asset> {
    let requested = config.language.requested();
    if !requested.trim().eq_ignore_ascii_case("auto") || config.spoken_languages.len() < 2 {
        return Vec::new();
    }
    crate::tinyasr::manager::root(app)
        .map(|dir| crate::tinyasr::manager::installed(&dir))
        .unwrap_or_default()
}

/// Builds the plan once at key-down and keeps it on the take record for both
/// the live routing worker and the stop path.
pub(in crate::commands::audio) fn fix_plan_at_key_down<R: RecordingRuntime>(
    app: &AppHandle<R>,
    config: &RecordingConfig,
    generation: u64,
) -> AudioRoutingPlan {
    let plan = plan_for_take(
        &config.current_engine,
        &config.current_model,
        config.language.requested(),
        &config.spoken_languages,
        &installed_packs(app, config),
    );
    crate::recording::take::set_audio_plan(TakeId::new(generation), plan.clone());
    plan
}
