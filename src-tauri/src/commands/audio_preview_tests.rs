use super::{parakeet_preview_runs, parakeet_preview_sink_eligible};
use crate::commands::audio::RecordingConfig;

pub(super) fn parakeet_config() -> RecordingConfig {
    RecordingConfig {
        show_pill_widget: true,
        pill_indicator_mode: "when_recording".to_string(),
        ai_enabled: false,
        ai_provider: String::new(),
        ai_model: String::new(),
        current_model: String::new(),
        current_engine: "parakeet".to_string(),
        spoken_languages: vec!["en".to_string()],
        auto_router_v2_reroute_enabled: false,
        speech_language: "en".to_string(),
        language: crate::menu::languages::LanguageResolution::Honoured {
            language: "en".to_string(),
        },
        transcription_task: "transcribe".to_string(),
        final_text_language: "en".to_string(),
        show_recording_status: true,
        selected_microphone: None,
        auto_paste_transcription: true,
        loaded_at: std::time::Instant::now(),
    }
}

#[test]
fn windows_previews_only_onnx_models_on_an_admitted_cpu() {
    let admitted = || Ok(());
    for model in ["parakeet-tdt-0.6b-v3", "parakeet-ultra"] {
        assert!(
            parakeet_preview_runs("windows", "x86_64", model, admitted),
            "{model}"
        );
        assert!(
            !parakeet_preview_runs("windows", "x86_64", model, || Err("no AVX2")),
            "{model} on an unsupported CPU"
        );
        assert!(
            !parakeet_preview_runs("windows", "aarch64", model, admitted),
            "{model}"
        );

        let mut config = parakeet_config();
        config.current_model = model.to_string();
        assert_eq!(
            parakeet_preview_sink_eligible(true, true, true, false, &config),
            cfg!(target_os = "macos")
                || cfg!(all(target_os = "windows", target_arch = "x86_64"))
                    && crate::onnx_runtime::require_cpu().is_ok(),
            "{model}"
        );
    }
    for model in [
        "parakeet-tdt-0.6b-v2",
        "parakeet-unified-640ms",
        "cohere-transcribe-2-nano-8bit",
    ] {
        assert!(
            !parakeet_preview_runs("windows", "x86_64", model, admitted),
            "{model}"
        );
    }
    assert!(parakeet_preview_runs(
        "macos",
        "aarch64",
        "parakeet-tdt-0.6b-v2",
        || Err("never asked")
    ));
}
