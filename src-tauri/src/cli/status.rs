use std::error::Error;

use serde_json::json;

use crate::commands::model::get_model_status;
use crate::commands::settings::get_settings;

use super::{OutputArgs, StatusArgs};

pub(super) fn router_plan_cloud_scope(active_engine: &str, cloud_ids: &[String]) -> Vec<String> {
    crate::cloud_stt::CloudProvider::from_id(active_engine)
        .map(|provider| provider.id().to_owned())
        .filter(|active| cloud_ids.iter().any(|provider| provider == active))
        .into_iter()
        .collect()
}

pub(super) fn fail_closed_remote_plan(
    spoken: Vec<String>,
    model: String,
) -> crate::recognition::router_v2::MultiLanguagePlan {
    use crate::recognition::router_v2::{MultiLanguagePlan, PlannedEngine};
    if spoken.len() <= 1 {
        return MultiLanguagePlan::SingleEngine { spoken };
    }
    MultiLanguagePlan::PrimaryWithAlternates {
        primary: PlannedEngine::runtime("remote", model),
        alternates: Vec::new(),
        spoken,
    }
}

pub(super) fn filter_plan_for_bound(
    plan: crate::recognition::router_v2::MultiLanguagePlan,
    bound: crate::recognition::router_v2::ComputeTarget,
    cloud_allowed: bool,
) -> crate::recognition::router_v2::MultiLanguagePlan {
    use crate::recognition::router_v2::{automatic_target_allowed, MultiLanguagePlan};
    match plan {
        MultiLanguagePlan::PrimaryWithAlternates {
            primary,
            alternates,
            spoken,
        } => MultiLanguagePlan::PrimaryWithAlternates {
            primary,
            alternates: alternates
                .into_iter()
                .filter(|target| automatic_target_allowed(bound, target, cloud_allowed))
                .collect(),
            spoken,
        },
        other => other,
    }
}

pub(super) async fn run_router_plan(
    app: &tauri::AppHandle,
    args: OutputArgs,
) -> Result<(), Box<dyn Error>> {
    use crate::recognition::router::Facts;
    use crate::recognition::router_v2::{
        compute_target, plan_multilingual, plan_multilingual_for_primary, MultiLanguagePlan,
        PlannedEngine,
    };

    let settings = get_settings(app.clone()).await?;
    let downloaded = crate::recognition::downloaded_local_models(app, true, true).await;
    let machine = crate::recognition::current_machine(app).await;
    let cloud_ids = crate::cloud_stt::CloudProvider::ALL
        .iter()
        .filter(|provider| {
            crate::secure_store::secure_has(app, provider.key_name()).unwrap_or(false)
        })
        .map(|provider| provider.id().to_owned())
        .collect::<Vec<_>>();
    let scoped_cloud_ids = router_plan_cloud_scope(&settings.current_model_engine, &cloud_ids);
    let cloud_keys = scoped_cloud_ids
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let cloud_model_entries = scoped_cloud_ids
        .iter()
        .filter_map(|provider_id| {
            crate::cloud_stt::CloudProvider::from_id(provider_id).map(|provider| {
                (
                    provider.id().to_owned(),
                    provider.selected_model(app).id.to_owned(),
                )
            })
        })
        .collect::<Vec<_>>();
    let cloud_model_refs = cloud_model_entries
        .iter()
        .map(|(provider, model)| (provider.as_str(), model.as_str()))
        .collect::<Vec<_>>();
    let spoken = crate::commands::settings::normalize_spoken_languages(
        settings.spoken_languages.clone(),
        &settings.speech_language,
    );
    let spoken_refs = spoken.iter().map(String::as_str).collect::<Vec<_>>();
    let cloud_allowed = !cloud_keys.is_empty();
    let facts = Facts {
        machine,
        language: &settings.speech_language,
        spoken: &spoken_refs,
        downloaded: &downloaded,
        cloud_keys: &cloud_keys,
        cloud_models: &cloud_model_refs,
        cloud_allowed,
    };
    let plan = if settings.current_model_engine == "remote" {
        fail_closed_remote_plan(
            spoken.clone(),
            if settings.current_model.is_empty() {
                "remote".to_owned()
            } else {
                settings.current_model.clone()
            },
        )
    } else if !settings.current_model_engine.is_empty()
        && (!settings.current_model.is_empty()
            || crate::cloud_stt::CloudProvider::from_id(&settings.current_model_engine).is_some())
    {
        let model = if settings.current_model.is_empty() {
            settings.current_model_engine.clone()
        } else {
            settings.current_model.clone()
        };
        let primary = PlannedEngine::runtime(settings.current_model_engine.clone(), model);
        let bound = compute_target(&settings.current_model_engine);
        filter_plan_for_bound(
            plan_multilingual_for_primary(&facts, primary),
            bound,
            cloud_allowed,
        )
    } else {
        plan_multilingual(&facts)
    };

    if args.json {
        let payload = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "read_only": true,
            "facts": {
                "language": settings.speech_language,
                "spoken_languages": spoken,
                "downloaded_models": downloaded,
                "cloud_providers_with_keys": cloud_ids,
                "cloud_allowed": cloud_allowed,
                "auto_router_v2_reroute_enabled": settings.auto_router_v2_reroute_enabled,
            },
            "plan": plan,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        match &plan {
            MultiLanguagePlan::SingleEngine { .. } => println!("strategy: single_engine"),
            MultiLanguagePlan::SingleMultilingualEngine { choice, .. } => println!(
                "strategy: single_multilingual_engine\nprimary: {} ({}, {:?})",
                choice.model, choice.engine, choice.compute
            ),
            MultiLanguagePlan::PrimaryWithAlternates {
                primary,
                alternates,
                ..
            } => {
                println!("strategy: primary_with_alternates");
                println!(
                    "primary: {} ({}, {:?})",
                    primary.model, primary.engine, primary.compute
                );
                if alternates.is_empty() {
                    println!("alternates: none ready");
                } else {
                    for alternate in alternates {
                        println!(
                            "alternate: {} ({}, {:?})",
                            alternate.model, alternate.engine, alternate.compute
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

pub(super) async fn run_status(
    app: &tauri::AppHandle,
    args: StatusArgs,
) -> Result<(), Box<dyn Error>> {
    let settings = get_settings(app.clone()).await?;
    let availability = crate::recognition_availability_snapshot(app).await;

    if args.json {
        let payload = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "settings": {
                "current_model": settings.current_model,
                "current_model_engine": settings.current_model_engine,
                "speech_language": settings.speech_language,
                "transcription_task": settings.transcription_task,
                "final_text_language": settings.final_text_language,
            },
            "availability": availability,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!("version:  {}", env!("CARGO_PKG_VERSION"));
        println!(
            "model:    {} ({})",
            settings.current_model, settings.current_model_engine
        );
        println!("language: {}", settings.speech_language);
        println!("engines:  {}", format_availability(&availability));
    }
    Ok(())
}

pub(super) async fn run_models(
    app: &tauri::AppHandle,
    args: OutputArgs,
) -> Result<(), Box<dyn Error>> {
    let response = get_model_status(app.clone()).await?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&response)?);
    } else {
        for m in &response.models {
            let state = if m.downloaded {
                "ready"
            } else {
                "not downloaded"
            };
            println!("{:40} {:10} {}", m.display_name, m.engine, state);
        }
    }
    Ok(())
}

pub(super) fn format_availability(snap: &crate::RecognitionAvailabilitySnapshot) -> String {
    let parts: Vec<&str> = [
        snap.tinyasr_available.then_some("tinyasr"),
        snap.whisper_available.then_some("whisper"),
        snap.parakeet_available.then_some("parakeet"),
        (snap.cloud_selected && snap.cloud_ready).then_some("cloud"),
        snap.remote_available.then_some("remote"),
    ]
    .into_iter()
    .flatten()
    .collect();
    if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join(", ")
    }
}
