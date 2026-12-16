use crate::writing;
use serde_json::json;
use tauri::{Emitter, Manager};

const ADD_REQUEST: &str = "vocabulary-add";
const MAX_TERM_BYTES: usize = 512;

#[derive(clap::Args, Debug, serde::Deserialize, serde::Serialize)]
pub(crate) struct AddArgs {
    /// The spelling to save in Dictionary.
    pub(super) word: String,
    /// The misheard or alternate spelling as spoken.
    #[arg(long)]
    pub(super) spoken_form: Option<String>,
}

impl AddArgs {
    fn validate(&self) -> Result<(), &'static str> {
        let valid = |term: &str| {
            !term.trim().is_empty()
                && term.len() <= MAX_TERM_BYTES
                && !term.chars().any(char::is_control)
        };
        if !valid(&self.word) || self.spoken_form.as_deref().is_some_and(|term| !valid(term)) {
            return Err("Supply a nonempty Dictionary term and optional spoken form, each at most 512 bytes.");
        }
        Ok(())
    }

    pub(crate) fn forward(&self, identifier: &str) -> Result<Option<bool>, &'static str> {
        use crate::dictate_cli::{client, Reply};
        self.validate()?;
        let body =
            serde_json::to_vec(self).map_err(|_| "Could not encode the Dictionary entry.")?;
        let result = client::json_request(
            std::time::Duration::from_secs(5),
            ADD_REQUEST,
            |port, token| {
                vec![
                    "voicetypr".into(),
                    ADD_REQUEST.into(),
                    port.to_string(),
                    token.into(),
                    hex::encode(body),
                ]
            },
            |args| client::forward(identifier, args),
        );
        match result {
            Ok(value) => value
                .as_bool()
                .map(Some)
                .ok_or("Could not save Dictionary entry."),
            Err(Reply::NotRunning) => Ok(None),
            Err(_) => Err("The running Voicetypr app could not confirm the Dictionary change."),
        }
    }

    pub(crate) fn print_result(added: bool) {
        println!(
            "{}",
            if added {
                "Added a learned word to Dictionary."
            } else {
                "The enabled word is already in Dictionary."
            }
        );
    }

    pub(crate) fn save<R: tauri::Runtime>(
        &self,
        handle: &tauri::AppHandle<R>,
    ) -> Result<bool, String> {
        self.validate()?;
        let mut settings = writing::load_writing_settings(handle)?;
        let word = self.word.trim();
        if let Some(existing) = settings.custom_words.iter().find(|entry| {
            entry.scope == writing::TermScope::Global
                && entry.language.is_none()
                && entry.phrase.eq_ignore_ascii_case(word)
        }) {
            if existing.enabled {
                return Ok(false);
            }
            return Err("The word is disabled in Dictionary. Enable or edit it there.".into());
        }
        settings.custom_words.push(writing::CustomWord {
            phrase: word.into(),
            spoken_form: self
                .spoken_form
                .as_deref()
                .map(str::trim)
                .map(str::to_owned),
            enabled: true,
            source: writing::TermSource::Learned,
            ..Default::default()
        });
        writing::save_writing_settings(handle, &settings)?;
        Ok(true)
    }
}

pub(crate) fn handle_second_instance(app: &tauri::AppHandle, args: &[String]) -> bool {
    if args.get(1).map(String::as_str) != Some(ADD_REQUEST) {
        return false;
    }
    let [_, _, port, token, body] = args else {
        return true;
    };
    let Ok(port) = port.parse::<u16>() else {
        return true;
    };
    if port == 0
        || token.len() != 32
        || !token.bytes().all(|byte| byte.is_ascii_hexdigit())
        || body.len() > 8 * MAX_TERM_BYTES + 128
    {
        return true;
    }
    let Ok(body) = hex::decode(body) else {
        return true;
    };
    let Ok(add) = serde_json::from_slice::<AddArgs>(&body) else {
        return true;
    };
    let app = app.clone();
    let token = token.clone();
    tauri::async_runtime::spawn(async move {
        use tokio::io::AsyncWriteExt;
        let Some(mut stream) = crate::dictate_cli::app::accept_request(port, &token).await else {
            return;
        };
        let save = if app.try_state::<crate::AppState>().is_some() {
            add.save(&app)
        } else {
            Err("Voicetypr is starting. Retry the Dictionary change.".into())
        };
        let value = match save {
            Ok(added) => {
                if added {
                    crate::commands::audio::invalidate_recording_config_cache(&app).await;
                    let _ = app.emit("dictionary-changed", ());
                }
                json!(added)
            }
            Err(_) => serde_json::Value::Null,
        };
        let _ = stream
            .write_all(format!("{token} {ADD_REQUEST} {value}\n").as_bytes())
            .await;
    });
    true
}
