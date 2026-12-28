//! Local register profiles. Only validated app keys and numeric aggregates are persisted.
use crate::commands::dictionary_suggestions::DictionarySuggestion;
use crate::context_capture::app_display_name;
use clap::{Args, Subcommand};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;
use transcript_text::tone::{extract_tone_observation, AppToneProfile};

pub(crate) const SETTING: &str = "learned_tone_enabled";
const MAX_APPS: usize = 128;
const MAX_SAMPLE_BYTES: usize = 16 * 1024;
const SAMPLE_LIFETIME: Duration = Duration::from_secs(300);
type Profiles = BTreeMap<String, AppToneProfile>;

fn allowed(enabled: bool, keep_words: bool) -> bool {
    enabled && !keep_words
}

fn setting_enabled<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
    app.store("settings")
        .ok()
        .and_then(|store| store.get(SETTING))
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

pub(crate) fn enabled<R: tauri::Runtime>(app: &AppHandle<R>) -> bool {
    allowed(setting_enabled(app), crate::ai::keep_words::read(app))
}

fn app_key(app_name: &str) -> Option<String> {
    let key = app_name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
        .to_lowercase();
    let key = key.strip_suffix(".exe").unwrap_or(&key);
    let key = match key {
        "slack-desktop" => "slack",
        "apple-mail" => "mail",
        "cursor-ide" => "cursor",
        other => other,
    };
    (!key.is_empty()
        && key.len() <= 128
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')))
    .then(|| key.to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ActiveApp {
    pub key: String,
    pub app_name: String,
}

pub(crate) fn active_app(app: &AppHandle) -> Option<ActiveApp> {
    if !enabled(app) || keytrigger::backend::secure_input_enabled() {
        return None;
    }
    let window = active_win_pos_rs::get_active_window().ok()?;
    if keytrigger::backend::secure_input_enabled() {
        return None;
    }
    let app_name = crate::context_capture::app_display_name::window_name(
        window.app_name,
        &window.process_path,
    );
    let key = app_key(&app_name)?;
    Some(ActiveApp { key, app_name })
}

pub(crate) fn active_key(app: &AppHandle) -> Option<String> {
    active_app(app).map(|active| active.key)
}

fn load(dir: &Path) -> io::Result<Profiles> {
    let file = match File::open(dir.join("tone-profiles.json")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Profiles::new()),
        Err(error) => return Err(error),
    };
    serde_json::from_reader(file).map_err(io::Error::other)
}

fn mutate(dir: &Path, load_existing: bool, change: impl FnOnce(&mut Profiles)) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    // Shared by the desktop and CLI. Keep the lock across atomic replacement.
    let lock = options.open(dir.join("tone-profiles.lock"))?;
    lock.lock()?;
    let mut profiles = if load_existing {
        load(dir)?
    } else {
        Profiles::new()
    };
    change(&mut profiles);
    let file = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    serde_json::to_writer(file.as_file(), &profiles).map_err(io::Error::other)?;
    file.as_file().sync_all()?;
    file.persist(dir.join("tone-profiles.json"))?;
    Ok(())
}

/// Whether two profile keys name one app, as `visual-studio-code` and
/// `vs-code` do since apps are recorded under their product names.
fn same_app_key(left: &str, right: &str) -> bool {
    let product =
        |key: &str| app_display_name::product_where(|alias| app_key(alias).as_deref() == Some(key));
    left == right || product(left).is_some_and(|name| product(right) == Some(name))
}

/// The key already holding this app's profile, so learned tone survives a
/// rename. Stored keys are never rewritten: sync IDs are derived from them.
fn stored_key(profiles: &Profiles, key: &str) -> String {
    profiles
        .iter()
        .filter(|(stored, _)| same_app_key(stored, key))
        .max_by_key(|(_, profile)| profile.updated_at_ms)
        .map_or_else(|| key.to_owned(), |(stored, _)| stored.clone())
}

fn record(
    dir: &Path,
    key: String,
    delivered: &str,
    edited: Option<&str>,
    now_ms: u64,
) -> io::Result<()> {
    let observation = extract_tone_observation(delivered, edited);
    mutate(dir, true, |profiles| {
        let key = stored_key(profiles, &key);
        if profiles.len() >= MAX_APPS && !profiles.contains_key(&key) {
            let oldest = profiles
                .iter()
                .min_by_key(|(_, profile)| profile.updated_at_ms)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                profiles.remove(&oldest);
            }
        }
        profiles
            .entry(key)
            .or_default()
            .record_observation(observation, now_ms);
    })
}

fn reset(dir: &Path, key: Option<&str>) -> io::Result<()> {
    mutate(dir, key.is_some(), |profiles| match key {
        Some(key) => {
            profiles.remove(key);
        }
        None => profiles.clear(),
    })
}

fn guidance(dir: &Path, name: &str, enabled: bool, keep_words: bool) -> Option<String> {
    if !allowed(enabled, keep_words) {
        return None;
    }
    let profiles = load(dir).ok()?;
    let key = stored_key(&profiles, &app_key(name)?);
    profiles.get(&key)?.prompt_guidance()
}

pub(crate) fn prompt_guidance(
    app: &AppHandle,
    name: Option<&str>,
    keep_words: bool,
) -> Option<String> {
    let dir = app.path().app_data_dir().ok()?;
    guidance(&dir, name?, setting_enabled(app), keep_words)
}

#[derive(Serialize)]
pub(crate) struct Summary {
    app_key: String,
    sample_count: u32,
    badges: Vec<&'static str>,
}

fn summaries(dir: &Path) -> io::Result<Vec<Summary>> {
    Ok(load(dir)?
        .into_iter()
        .map(|(app_key, profile)| Summary {
            app_key,
            sample_count: profile.sample_count,
            badges: profile.badges(),
        })
        .collect())
}

struct Pending {
    generation: u64,
    app_key: String,
    app_name: Option<String>,
    delivered: String,
    raw: Option<String>,
    expires_at: Instant,
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

fn scope_from_app_name(app_name: Option<&str>) -> crate::writing::TermScope {
    app_name
        .map(str::trim)
        .filter(|name| {
            !name.is_empty()
                && !name.eq_ignore_ascii_case("other")
                && !name.chars().any(char::is_control)
        })
        .map(|name| crate::writing::TermScope::App {
            app_name: name.to_owned(),
        })
        .unwrap_or(crate::writing::TermScope::Global)
}

fn bounded_raw(text: &str, raw: Option<&str>) -> Option<String> {
    raw.filter(|original| {
        !original.trim().is_empty() && *original != text && original.len() <= MAX_SAMPLE_BYTES
    })
    .map(str::to_owned)
}

pub(crate) fn remember_insertion(
    app: &AppHandle,
    generation: u64,
    key: String,
    app_name: Option<&str>,
    text: &str,
    raw: Option<&str>,
) {
    if text.trim().is_empty() || text.len() > MAX_SAMPLE_BYTES || !enabled(app) {
        return;
    }
    let Ok(mut pending) = PENDING.lock() else {
        return;
    };
    if !enabled(app)
        || pending
            .as_ref()
            .is_some_and(|sample| sample.generation > generation)
    {
        return;
    }
    *pending = Some(Pending {
        generation,
        app_key: key,
        app_name: app_name.map(str::to_owned),
        delivered: text.to_owned(),
        raw: bounded_raw(text, raw),
        expires_at: Instant::now() + SAMPLE_LIFETIME,
    });
    drop(pending);
    let _ = app.emit("tone-feedback-changed", ());
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(SAMPLE_LIFETIME).await;
        let expired = PENDING.lock().ok().is_some_and(|mut pending| {
            if pending
                .as_ref()
                .is_some_and(|sample| sample.generation == generation)
            {
                pending.take();
                true
            } else {
                false
            }
        });
        if expired {
            let _ = app.emit("tone-feedback-changed", ());
        }
    });
}

pub(crate) fn discard_pending<R: tauri::Runtime>(app: &AppHandle<R>) {
    if PENDING
        .lock()
        .ok()
        .and_then(|mut pending| pending.take())
        .is_some()
    {
        let _ = app.emit("tone-feedback-changed", ());
    }
}

#[derive(Serialize)]
pub(crate) struct FeedbackTarget {
    id: String,
    app_key: String,
}

#[tauri::command]
pub(crate) fn tone_feedback_target(app: AppHandle) -> Option<FeedbackTarget> {
    if !enabled(&app) {
        return None;
    }
    let pending = PENDING.lock().ok()?;
    let sample = pending
        .as_ref()
        .filter(|sample| sample.expires_at > Instant::now())?;
    Some(FeedbackTarget {
        id: sample.generation.to_string(),
        app_key: sample.app_key.clone(),
    })
}

const STORE_ERROR: &str = "Could not access local tone profiles";

fn record_tone_feedback_at<R: tauri::Runtime>(
    app: &AppHandle<R>,
    dir: &Path,
    id: String,
    edited: Option<String>,
    offer_fn: impl FnOnce(&Pending, &str, crate::writing::TermScope) -> Vec<DictionarySuggestion>,
) -> Result<Vec<DictionarySuggestion>, &'static str> {
    if edited
        .as_ref()
        .is_some_and(|text| text.trim().is_empty() || text.len() > MAX_SAMPLE_BYTES)
    {
        return Err("Enter the edited dictation text (up to 16 KiB)");
    }
    let mut pending = PENDING.lock().map_err(|_| STORE_ERROR)?;
    if !enabled(app) {
        pending.take();
        return Err("Learned tone is paused");
    }
    let generation = id.parse::<u64>().ok();
    let sample = pending
        .as_ref()
        .filter(|sample| {
            Some(sample.generation) == generation && sample.expires_at > Instant::now()
        })
        .ok_or("This dictation is no longer available for tone feedback")?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    record(
        dir,
        sample.app_key.clone(),
        &sample.delivered,
        edited.as_deref(),
        now.as_millis() as u64,
    )
    .map_err(|_| STORE_ERROR)?;
    let sample = pending.take().ok_or(STORE_ERROR)?;
    drop(pending);
    let _ = app.emit("tone-feedback-changed", ());
    let offered = match edited.as_deref().map(str::trim) {
        Some(edited_text) if edited_text != sample.delivered.trim() => {
            let scope = scope_from_app_name(sample.app_name.as_deref());
            offer_fn(&sample, edited_text, scope)
        }
        _ => Vec::new(),
    };
    Ok(offered)
}

#[tauri::command]
pub(crate) fn record_tone_feedback(
    app: AppHandle,
    id: String,
    edited: Option<String>,
) -> Result<Vec<DictionarySuggestion>, &'static str> {
    let dir = app.path().app_data_dir().map_err(|_| STORE_ERROR)?;
    record_tone_feedback_at(&app, &dir, id, edited, |sample, edited_text, scope| {
        crate::commands::dictionary_suggestions::offer_from_text_edit(
            &app,
            &sample.delivered,
            sample.raw.as_deref(),
            edited_text,
            scope,
        )
    })
}

#[tauri::command]
pub(crate) fn list_tone_profiles(app: AppHandle) -> Result<Vec<Summary>, &'static str> {
    summaries(&app.path().app_data_dir().map_err(|_| STORE_ERROR)?).map_err(|_| STORE_ERROR)
}

#[tauri::command]
pub(crate) fn reset_tone_profiles(app: AppHandle, key: Option<String>) -> Result<(), &'static str> {
    let key = parse_reset_key(key.as_deref())?;
    let dir = app.path().app_data_dir().map_err(|_| STORE_ERROR)?;
    let mut pending = PENDING.lock().map_err(|_| STORE_ERROR)?;
    reset(&dir, key.as_deref()).map_err(|_| STORE_ERROR)?;
    if pending.as_ref().is_some_and(|sample| {
        key.as_ref()
            .is_none_or(|key| same_app_key(key, &sample.app_key))
    }) {
        pending.take();
    }
    drop(pending);
    let _ = app.emit("tone-feedback-changed", ());
    Ok(())
}

fn parse_reset_key(key: Option<&str>) -> Result<Option<String>, &'static str> {
    key.map(|value| app_key(value).ok_or("Invalid app key"))
        .transpose()
}

#[derive(Args, Debug)]
pub(crate) struct ToneArgs {
    #[arg(long, global = true)]
    pub(crate) json: bool,
    #[command(subcommand)]
    action: ToneAction,
}

#[derive(Subcommand, Debug)]
enum ToneAction {
    /// List local profiles and register badges.
    List,
    /// Reset one app, or use --all to reset every app.
    Reset {
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        app_key: Option<String>,
        #[arg(long)]
        all: bool,
    },
}

pub(crate) fn run_cli(identifier: &str, args: &ToneArgs) -> Result<(), &'static str> {
    // Matches Tauri's app_data_dir for desktop.
    let dir = dirs::data_dir().ok_or(STORE_ERROR)?.join(identifier);
    match &args.action {
        ToneAction::List => {
            let summaries = summaries(&dir).map_err(|_| STORE_ERROR)?;
            if args.json {
                println!(
                    "{}",
                    serde_json::to_string(&summaries).map_err(|_| STORE_ERROR)?
                );
            } else if summaries.is_empty() {
                println!("No learned tone profiles.");
            } else {
                for summary in summaries {
                    println!(
                        "{} ({} samples) {}",
                        summary.app_key,
                        summary.sample_count,
                        summary.badges.join(" · ")
                    );
                }
            }
        }
        ToneAction::Reset { app_key, .. } => {
            let key = parse_reset_key(app_key.as_deref())?;
            reset(&dir, key.as_deref()).map_err(|_| STORE_ERROR)?;
            if args.json {
                println!("{}", serde_json::json!({ "reset": true, "app_key": key }));
            } else {
                println!("Tone profiles reset.");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(dir: &Path, key: &str, now: u64) {
        record(dir, key.into(), "Hey, I'll send it", None, now).unwrap();
    }

    #[test]
    fn a_profile_saved_under_an_old_app_name_stays_reachable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        for now in 1..=20 {
            add(path, "visual-studio-code", now);
        }
        let learned = guidance(path, "Visual Studio Code", true, false);
        assert!(learned.is_some());
        assert_eq!(guidance(path, "VS Code", true, false), learned);

        add(path, &app_key("VS Code").unwrap(), 21);
        let profiles = load(path).unwrap();
        assert_eq!(
            profiles.keys().collect::<Vec<_>>(),
            vec!["visual-studio-code"]
        );
        assert_eq!(profiles["visual-studio-code"].sample_count, 21);

        for (stored, name) in [
            ("msedge", "Microsoft Edge"),
            ("olk", "Outlook"),
            ("winword", "Microsoft Word"),
        ] {
            assert!(same_app_key(stored, &app_key(name).unwrap()), "{stored}");
        }
        assert!(!same_app_key("pwsh", "windows-powershell"));
        assert!(!same_app_key("powershell", "powershell-7"));
    }

    #[test]
    fn private_persistence_and_resets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        add(path, "slack", 1);
        add(path, "mail", 2);
        assert_eq!(load(path).unwrap()["slack"].sample_count, 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(path.join("tone-profiles.json"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        reset(path, Some("slack")).unwrap();
        assert_eq!(load(path).unwrap().keys().collect::<Vec<_>>(), vec!["mail"]);
        reset(path, None).unwrap();
        assert!(load(path).unwrap().is_empty());
    }

    #[test]
    fn evicts_least_recently_updated_app_at_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        for index in 0..MAX_APPS {
            add(path, &format!("app-{index}"), index as u64);
        }
        add(path, "app-0", MAX_APPS as u64);
        add(path, "slack", MAX_APPS as u64 + 1);
        let profiles = load(path).unwrap();
        assert_eq!(profiles.len(), MAX_APPS);
        assert_eq!(profiles["app-0"].sample_count, 2);
        assert!(!profiles.contains_key("app-1"));
    }

    #[test]
    fn register_stays_out_of_known_terms() {
        use crate::ai::prompts::{self, EnhancementPreset};
        let base = prompts::build_enhancement_prompt(
            Some("Voicetypr"),
            &crate::ai::EnhancementOptions {
                preset: EnhancementPreset::Message,
            },
            Some("en"),
        );
        let guidance = "User's usual register in this app: casual.";
        let prompt = prompts::with_learned_register(base.clone(), Some(guidance), true);
        assert!(prompt.contains(guidance));
        assert_eq!(prompts::known_terms(&prompt), "Voicetypr");
        assert_eq!(
            prompts::with_learned_register(base.clone(), Some(guidance), false),
            base
        );
    }

    #[test]
    fn opt_out_suppresses_guidance() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        for now in 0..3 {
            add(path, "slack", now);
        }
        assert!(guidance(path, "Slack Desktop", true, false).is_some());
        assert!(guidance(path, "Slack Desktop", true, true).is_none());
        assert!(guidance(path, "Slack Desktop", false, false).is_none());
    }
}

#[cfg(test)]
#[path = "tone_feedback_tests.rs"]
mod feedback_tests;
