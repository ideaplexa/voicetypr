use crate::agent_loop::vocabulary::AddArgs;
use crate::{
    provider_capabilities::{command::parakeet_backend, parakeet_bias_limit},
    writing,
};
use serde_json::json;

#[derive(clap::Subcommand, Debug)]
pub(super) enum Vocabulary {
    /// Add a learned word to the desktop Dictionary.
    Add(AddArgs),
    /// Show ranked spellings and provider budget use without transcribing audio.
    Rank {
        #[arg(long)]
        app: Option<String>,
        #[arg(long)]
        language: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

impl Vocabulary {
    pub(super) fn run(self, handle: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
        let Self::Rank {
            app,
            language,
            json,
        } = self
        else {
            if let Self::Add(args) = self {
                AddArgs::print_result(args.save(handle)?);
            }
            return Ok(());
        };
        let mut settings = writing::vocabulary_scope::load(handle, None)?;
        settings.vocabulary.context.app_name = app;
        let lang = language.as_deref();
        let terms = writing::effective_vocabulary_terms(&settings, lang);
        let whisper = writing::compile_whisper_initial_prompt_for_settings(&settings, lang);
        let cloud = writing::cloud_prompt(
            &settings,
            lang,
            crate::cloud_stt::common::TRANSCRIPTION_PROMPT_MAX_BYTES,
        );
        let soniox = writing::compile_soniox_context(&settings, lang);
        let model = crate::commands::settings::read_settings_snapshot(handle)?.current_model;
        let bias = parakeet_bias_limit(&model, parakeet_backend(handle, &model), lang);
        let budgets = json!({
            "whisper_bytes": whisper.unwrap_or_default().len(),
            "openai_groq_bytes": cloud.unwrap_or_default().len(),
            "soniox_json_bytes": soniox.map( |s| serde_json::to_vec(&s)).transpose()?.unwrap_or_default().len(),
            "deepgram_keyterms": writing::compile_deepgram_keyterms(&settings,lang).len(),
            "parakeet_bias_model": model,
            "parakeet_bias_cap": bias,
            "parakeet_bias_terms": writing::parakeet_vocabulary_for_model(&settings,&model,lang).len().min(bias),
            "polish_bytes": writing::smart_formatting_ai_context(&settings,lang).unwrap_or_default().len()
        });
        if json {
            println!("{}", json!({"terms":terms,"budgets":budgets}));
        } else {
            for (i, term) in terms.iter().enumerate() {
                println!("{}. {term}", i + 1);
            }
            println!("{budgets}");
        }
        Ok(())
    }
}
