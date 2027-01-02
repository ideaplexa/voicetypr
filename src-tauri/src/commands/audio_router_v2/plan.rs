use super::super::*;
use crate::recognition::router_v2::{automatic_target_allowed, ComputeTarget, MultiLanguagePlan};
use crate::recording::origin::Origin;

pub(super) fn bound_compute(origin: &Origin) -> ComputeTarget {
    match origin {
        Origin::Local => ComputeTarget::Local,
        Origin::Cloud(_) => ComputeTarget::Cloud,
        Origin::Peer(_) | Origin::Unknown => ComputeTarget::Remote,
    }
}

pub(super) fn wav_duration_ms(path: &Path) -> Option<u64> {
    let reader = hound::WavReader::open(path).ok()?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 {
        return None;
    }
    // hound's duration is already per-channel frames, independent of channel count.
    let frames = u64::from(reader.duration());
    Some(frames.saturating_mul(1_000) / u64::from(spec.sample_rate))
}

pub(super) fn target_job(
    app: &AppHandle,
    job: &TranscriptionJob,
    target: &ActiveEngineSelection,
    language: &str,
) -> Option<TranscriptionJob> {
    let resolution = crate::commands::speech_language::resolve_for_source(
        app,
        target.engine_name(),
        target.model_name(),
        language,
    );
    let honoured_or_detects = resolution.honoured()
        || matches!(
            resolution,
            crate::menu::languages::LanguageResolution::AutoDetects { .. }
        );
    if !honoured_or_detects {
        return None;
    }
    let mut job = job.clone();
    job.engine = target.engine_name().to_owned();
    job.model = target.model_name().to_owned();
    job.spoken_language = resolution.used().map(str::to_owned);
    Some(job)
}

pub(super) fn filter_plan_for_bound(
    plan: MultiLanguagePlan,
    bound: ComputeTarget,
    cloud_allowed: bool,
    origin: &Origin,
) -> MultiLanguagePlan {
    match plan {
        MultiLanguagePlan::PrimaryWithAlternates {
            primary,
            alternates,
            spoken,
        } => MultiLanguagePlan::PrimaryWithAlternates {
            primary,
            alternates: alternates
                .into_iter()
                .filter(|target| {
                    automatic_target_allowed(bound, target, cloud_allowed)
                        && origin.allows_retry(Some(&target.engine), false)
                })
                .collect(),
            spoken,
        },
        other => other,
    }
}

pub(super) fn origin_cloud_key(origin: &Origin, app: &AppHandle) -> Option<String> {
    let Origin::Cloud(provider_id) = origin else {
        return None;
    };
    let provider = crate::cloud_stt::CloudProvider::from_id(provider_id)?;
    crate::secure_store::secure_has(app, provider.key_name())
        .unwrap_or(false)
        .then(|| provider.id().to_owned())
}

fn concrete_cloud_model(
    app: &AppHandle,
    provider: crate::cloud_stt::CloudProvider,
    requested: &str,
) -> String {
    let requested = requested.trim();
    if let Some(catalog) = provider.model_by_id(requested) {
        return catalog.id.to_owned();
    }
    if !requested.is_empty() && !requested.eq_ignore_ascii_case(provider.id()) {
        return requested.to_owned();
    }
    provider.selected_model(app).id.to_owned()
}

pub(super) fn active_cloud_model(
    app: &AppHandle,
    engine: &ActiveEngineSelection,
) -> Option<String> {
    let ActiveEngineSelection::Cloud {
        provider,
        model_name,
    } = engine
    else {
        return None;
    };
    Some(concrete_cloud_model(app, *provider, model_name))
}

pub(super) fn configured_cloud_models(
    app: &AppHandle,
    cloud_ids: &[String],
) -> Vec<(String, String)> {
    cloud_ids
        .iter()
        .filter_map(|provider_id| {
            crate::cloud_stt::CloudProvider::from_id(provider_id).map(|provider| {
                (
                    provider.id().to_owned(),
                    provider.selected_model(app).id.to_owned(),
                )
            })
        })
        .collect()
}
