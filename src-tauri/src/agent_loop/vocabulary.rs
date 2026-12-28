use crate::writing;
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tauri::{Emitter, Manager};

const ADD_REQUEST: &str = "vocabulary-add";
const MAX_TERM_BYTES: usize = 512;
const MAX_REQUEST_BYTES: u64 = 4096;
const REQUEST_DIR: &str = "agent-requests";

#[derive(clap::Args, Debug, serde::Deserialize, serde::Serialize)]
pub(crate) struct AddArgs {
    /// The spelling to save in Dictionary.
    pub(super) word: String,
    /// The misheard or alternate spelling as spoken.
    #[arg(long)]
    pub(super) spoken_form: Option<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct PendingRequest {
    add: AddArgs,
    ack_secret: String,
}

struct RequestFileGuard(PathBuf);

impl Drop for RequestFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn is_hex_nonce(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn request_path(data_dir: &Path, nonce: &str) -> Option<PathBuf> {
    if !is_hex_nonce(nonce) {
        return None;
    }
    Some(
        data_dir
            .join(REQUEST_DIR)
            .join(format!("vocab-{nonce}.json")),
    )
}

fn write_private_request(
    data_dir: &Path,
    add: &AddArgs,
) -> Result<(String, String, RequestFileGuard), &'static str> {
    let dir = data_dir.join(REQUEST_DIR);
    crate::recording::file_jobs::private_directory(&dir)
        .map_err(|_| "Could not prepare private Dictionary request directory.")?;
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let ack_secret = uuid::Uuid::new_v4().simple().to_string();
    let path = request_path(data_dir, &nonce).ok_or("Invalid request nonce.")?;
    let payload = serde_json::to_vec(&PendingRequest {
        add: AddArgs {
            word: add.word.clone(),
            spoken_form: add.spoken_form.clone(),
        },
        ack_secret: ack_secret.clone(),
    })
    .map_err(|_| "Could not encode the Dictionary entry.")?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|_| "Could not create private Dictionary request file.")?;
    let guard = RequestFileGuard(path);
    file.write_all(&payload)
        .and_then(|()| file.flush())
        .map_err(|_| "Could not write private Dictionary request file.")?;
    Ok((nonce, ack_secret, guard))
}

fn take_private_request(data_dir: &Path, nonce: &str) -> Option<PendingRequest> {
    let path = request_path(data_dir, nonce)?;
    let mut file = super::open_regular_read(&path).ok()?;
    let metadata = file.metadata().ok()?;
    if metadata.len() > MAX_REQUEST_BYTES {
        let _ = fs::remove_file(&path);
        return None;
    }
    let mut bytes = Vec::new();
    let read_ok = Read::by_ref(&mut file)
        .take(MAX_REQUEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_ok();
    let _ = fs::remove_file(&path);
    if !read_ok || bytes.len() as u64 > MAX_REQUEST_BYTES {
        return None;
    }
    let request: PendingRequest = serde_json::from_slice(&bytes).ok()?;
    if !is_hex_nonce(&request.ack_secret) || request.add.validate().is_err() {
        return None;
    }
    Some(request)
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

    pub(crate) fn forward<R: tauri::Runtime>(
        &self,
        handle: &tauri::AppHandle<R>,
        identifier: &str,
    ) -> Result<Option<bool>, &'static str> {
        use crate::dictate_cli::{client, Reply};
        self.validate()?;
        let data_dir = handle
            .path()
            .app_data_dir()
            .map_err(|_| "Could not resolve app data directory.")?;
        let (nonce, ack_secret, _guard) = write_private_request(&data_dir, self)?;
        let result = client::json_request(
            std::time::Duration::from_secs(5),
            ADD_REQUEST,
            |port, token| {
                vec![
                    "voicetypr".into(),
                    ADD_REQUEST.into(),
                    port.to_string(),
                    token.into(),
                    nonce.clone(),
                ]
            },
            |args| client::forward(identifier, args),
        );
        match result {
            Ok(value) => {
                let ack = value.get("ack").and_then(serde_json::Value::as_str);
                let added = value.get("added").and_then(serde_json::Value::as_bool);
                if ack == Some(ack_secret.as_str()) {
                    added.map(Some).ok_or("Could not save Dictionary entry.")
                } else {
                    Err("Could not authenticate the running Voicetypr app reply.")
                }
            }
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
    let [_, _, port, token, nonce] = args else {
        return true;
    };
    let Ok(port) = port.parse::<u16>() else {
        return true;
    };
    if port == 0 || !is_hex_nonce(token) || !is_hex_nonce(nonce) {
        return true;
    }
    let Ok(data_dir) = app.path().app_data_dir() else {
        return true;
    };
    let Some(request) = take_private_request(&data_dir, nonce) else {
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
            let _settings = crate::commands::settings::SETTINGS_SAVE_LOCK.lock().await;
            request.add.save(&app)
        } else {
            Err("Voicetypr is starting. Retry the Dictionary change.".into())
        };
        let value = match save {
            Ok(added) => {
                if added {
                    crate::commands::audio::invalidate_recording_config_cache(&app).await;
                    let _ = app.emit("dictionary-changed", ());
                }
                json!({ "ack": request.ack_secret, "added": added })
            }
            Err(_) => serde_json::Value::Null,
        };
        let _ = stream
            .write_all(format!("{token} {ADD_REQUEST} {value}\n").as_bytes())
            .await;
    });
    true
}

#[cfg(test)]
pub(super) fn roundtrip_private_request_for_test(
    data_dir: &Path,
    add: &AddArgs,
) -> (String, String, Option<AddArgs>) {
    let (nonce, ack_secret, _guard) = write_private_request(data_dir, add).unwrap();
    let taken = take_private_request(data_dir, &nonce);
    let second = take_private_request(data_dir, &nonce);
    assert!(second.is_none(), "request file must be single-use");
    let matched_ack = taken
        .as_ref()
        .map(|req| req.ack_secret.clone())
        .unwrap_or_default();
    (ack_secret, matched_ack, taken.map(|req| req.add))
}
