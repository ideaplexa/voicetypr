use std::collections::{HashMap, HashSet};

use keytrigger::KeyPhase;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_store::StoreExt;

pub use crate::commands::key_normalizer::is_single_key_shortcut;
use crate::commands::key_normalizer::{
    normalize_shortcut_keys, validate_key_combination,
    validate_key_combination_allowing_safe_single_key,
};
use crate::AppState;

pub(crate) const SHORTCUT_BINDINGS_KEY: &str = "shortcut_bindings";
const RETIRED_FORMATTING_SHORTCUTS_NOTICE_KEY: &str = "retired_formatting_shortcuts_notice_shown";

pub const MAX_SINGLE_KEY_BINDINGS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutAction {
    ToggleRecording,
    HoldToRecord,
    /// Toggle recording; the take ends with Enter after its paste.
    DictateAndSend,
    CommandMode,
    CancelRecording,
    CopyLastTranscription,
    PasteLastTranscription,
    ToggleAiFormatting,
    UndoPolish,
    OpenDashboard,
    Unknown,
}

impl ShortcutAction {
    fn from_persisted_action(action: &str) -> Self {
        match action {
            "toggle_recording" => Self::ToggleRecording,
            "hold_to_record" => Self::HoldToRecord,
            "command_mode" => Self::CommandMode,
            "dictate_and_send" => Self::DictateAndSend,
            "cancel_recording" => Self::CancelRecording,
            "copy_last_transcription" => Self::CopyLastTranscription,
            "paste_last_transcription" => Self::PasteLastTranscription,
            "toggle_ai_formatting" => Self::ToggleAiFormatting,
            "undo_polish" => Self::UndoPolish,
            "open_dashboard" => Self::OpenDashboard,
            _ => Self::Unknown,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::ToggleRecording => "toggle_recording",
            Self::HoldToRecord => "hold_to_record",
            Self::CommandMode => "command_mode",
            Self::DictateAndSend => "dictate_and_send",
            Self::CancelRecording => "cancel_recording",
            Self::CopyLastTranscription => "copy_last_transcription",
            Self::PasteLastTranscription => "paste_last_transcription",
            Self::ToggleAiFormatting => "toggle_ai_formatting",
            Self::UndoPolish => "undo_polish",
            Self::OpenDashboard => "open_dashboard",
            Self::Unknown => "unknown",
        }
    }
}

impl Serialize for ShortcutAction {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ShortcutAction {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let action = String::deserialize(deserializer)?;
        Ok(Self::from_persisted_action(&action))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutTrigger {
    Pressed,
    Hold,
}

/// How a binding is triggered. All shortcut kinds are routed through the native engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKind {
    #[default]
    Combo,
    ModifierHold,
    IsolatedTap,
}

/// A side-specific modifier for native modifier bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModifierSpec {
    pub modifier: ModifierKind,
    pub side: SideKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModifierKind {
    Alt,
    Control,
    Meta,
    Shift,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SideKind {
    Left,
    Right,
    Either,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutBinding {
    pub id: String,
    pub action: ShortcutAction,
    pub shortcut: String,
    pub trigger: ShortcutTrigger,
    pub enabled: bool,
    pub allow_risky_combo: bool,
    #[serde(default)]
    pub trigger_kind: TriggerKind,
    #[serde(default)]
    pub modifier: Option<ModifierSpec>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutSettings {
    pub bindings: Vec<ShortcutBinding>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShortcutActionDefinition {
    pub action: ShortcutAction,
    pub label: &'static str,
    pub description: &'static str,
    pub section: &'static str,
    pub recommended_trigger: ShortcutTrigger,
    pub allows_single_key: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CustomHoldTransition {
    Start,
    Stop,
    Noop,
}

pub(crate) fn pressed_shortcut_should_run(
    active_bindings: &mut HashSet<String>,
    binding_id: &str,
    event_state: KeyPhase,
) -> bool {
    match event_state {
        KeyPhase::Pressed => active_bindings.insert(binding_id.to_string()),
        KeyPhase::Released => {
            active_bindings.remove(binding_id);
            false
        }
    }
}

pub(crate) fn hold_shortcut_transition(
    active_bindings: &mut HashSet<String>,
    binding_id: &str,
    event_state: KeyPhase,
) -> CustomHoldTransition {
    match event_state {
        KeyPhase::Pressed => {
            if active_bindings.insert(binding_id.to_string()) && active_bindings.len() == 1 {
                CustomHoldTransition::Start
            } else {
                CustomHoldTransition::Noop
            }
        }
        KeyPhase::Released => {
            if active_bindings.remove(binding_id) && active_bindings.is_empty() {
                CustomHoldTransition::Stop
            } else {
                CustomHoldTransition::Noop
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ExistingShortcutStrings {
    pub primary_hotkey: Option<String>,
    pub ptt_hotkey: Option<String>,
}

#[tauri::command]
pub fn get_shortcut_settings(app: AppHandle) -> Result<ShortcutSettings, String> {
    load_shortcut_settings(&app)
}

/// Two-key default for new installs. Not Alt+Space on Windows: once the hook
/// swallows Space, the app sees a lone Alt tap and opens its menu bar.
#[cfg(target_os = "windows")]
pub(crate) const FALLBACK_PRIMARY: &str = "Control+Space";
#[cfg(not(target_os = "windows"))]
pub(crate) const FALLBACK_PRIMARY: &str = "Alt+Space";

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimaryShortcutKind {
    Combo,
    BareModifier,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimaryShortcutMode {
    Hold,
    Toggle,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetPrimaryRecordingShortcutRequest {
    pub kind: PrimaryShortcutKind,
    /// Combo accelerator, or a native modifier in `modifier:side` form.
    pub value: String,
    pub mode: PrimaryShortcutMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EffectivePrimaryShortcut {
    pub hotkey: Option<String>,
    pub binding: Option<ShortcutBinding>,
    pub mode: &'static str,
}

/// The lone-modifier row that records when no combo is authoritative, with its
/// index: the onboarding row first, then any other installable one.
fn active_native_primary(bindings: &[ShortcutBinding]) -> Option<(usize, &ShortcutBinding)> {
    let eligible = |(_, binding): &(usize, &ShortcutBinding)| {
        crate::trigger::mapping::records_as_lone_modifier(binding)
    };
    bindings
        .iter()
        .enumerate()
        .filter(eligible)
        .find(|(_, binding)| crate::trigger::mapping::is_onboarding_primary_id(&binding.id))
        .or_else(|| bindings.iter().enumerate().find(eligible))
}

/// Index of the row `effective_primary` shows as the primary, if a row is shown.
fn effective_primary_index(hotkey: &str, bindings: &[ShortcutBinding]) -> Option<usize> {
    if crate::trigger::mapping::combo_is_authoritative(hotkey) {
        return None;
    }
    active_native_primary(bindings).map(|(index, _)| index)
}

pub(crate) fn effective_primary(
    hotkey: &str,
    recording_mode: &str,
    bindings: &[ShortcutBinding],
) -> EffectivePrimaryShortcut {
    if crate::trigger::mapping::combo_is_authoritative(hotkey) {
        return EffectivePrimaryShortcut {
            hotkey: Some(hotkey.to_string()),
            binding: None,
            mode: if recording_mode == "push_to_talk" {
                "hold"
            } else {
                "toggle"
            },
        };
    }
    if let Some((_, binding)) = active_native_primary(bindings) {
        return EffectivePrimaryShortcut {
            hotkey: None,
            binding: Some(binding.clone()),
            mode: if binding.action == ShortcutAction::HoldToRecord {
                "hold"
            } else {
                "toggle"
            },
        };
    }
    EffectivePrimaryShortcut {
        hotkey: crate::trigger::mapping::fallback_primary_allowed(hotkey, bindings)
            .then(|| FALLBACK_PRIMARY.to_string()),
        binding: None,
        mode: if recording_mode == "push_to_talk" {
            "hold"
        } else {
            "toggle"
        },
    }
}

#[tauri::command]
pub fn get_effective_primary_shortcut(app: AppHandle) -> Result<EffectivePrimaryShortcut, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let hotkey = store
        .get("hotkey")
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| FALLBACK_PRIMARY.to_string());
    let mode = store
        .get("recording_mode")
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "toggle".to_string());
    let bindings = load_shortcut_settings(&app)?;
    Ok(effective_primary(&hotkey, &mode, &bindings.bindings))
}

fn parse_modifier(value: &str) -> Result<ModifierSpec, String> {
    let (modifier, side) = value.split_once(':').ok_or("Invalid bare modifier")?;
    let modifier = match modifier {
        "alt" => ModifierKind::Alt,
        "control" => ModifierKind::Control,
        "meta" => ModifierKind::Meta,
        "shift" => ModifierKind::Shift,
        _ => return Err("Invalid bare modifier".to_string()),
    };
    let side = match side {
        "left" => SideKind::Left,
        "right" => SideKind::Right,
        "either" => SideKind::Either,
        _ => return Err("Invalid modifier side".to_string()),
    };
    Ok(ModifierSpec { modifier, side })
}

fn replace_primary(
    hotkey: &str,
    settings: &ShortcutSettings,
    request: &SetPrimaryRecordingShortcutRequest,
) -> Result<(String, String, ShortcutSettings), String> {
    let captured_index = effective_primary_index(hotkey, &settings.bindings);
    let mut next = settings.clone();
    if let Some(binding) = captured_index.and_then(|index| next.bindings.get_mut(index)) {
        binding.enabled = false;
    }
    // Rows the notice reported as lost are turned off; it said so.
    for binding in &mut next.bindings {
        if binding.enabled && crate::trigger::validity::row_lost(binding).is_some() {
            binding.enabled = false;
        }
    }
    // The mode is always the one requested: what the editor shows is what is saved.
    let mode = match request.mode {
        PrimaryShortcutMode::Hold => "push_to_talk",
        PrimaryShortcutMode::Toggle => "toggle",
    };
    match request.kind {
        PrimaryShortcutKind::Combo => {
            let normalized = normalize_shortcut_keys(&request.value);
            if normalized.is_empty() || normalized.len() > 100 {
                return Err("Invalid shortcut format".to_string());
            }
            validate_key_combination_allowing_safe_single_key(&normalized)?;
            crate::trigger::validity::persisted_shortcut_status(
                crate::trigger::validity::StoredShortcut::Combo(&normalized),
            )
            .map_err(|unusable| unusable.refusal().to_string())?;
            Ok((normalized, mode.to_string(), next))
        }
        PrimaryShortcutKind::BareModifier => {
            let modifier = parse_modifier(&request.value)?;
            // Reuse the intended record, including one disabled by a previous combo.
            let reuse = captured_index.or_else(|| {
                next.bindings.iter().position(|b| {
                    crate::trigger::mapping::is_onboarding_primary_id(&b.id)
                        && matches!(
                            b.action,
                            ShortcutAction::HoldToRecord | ShortcutAction::ToggleRecording
                        )
                        && matches!(
                            b.trigger_kind,
                            TriggerKind::ModifierHold | TriggerKind::IsolatedTap
                        )
                })
            });
            // Dispatch resolves an id to its first installed row, so the written
            // row keeps its id only while no other row shares it.
            let unique_id = |index: usize| {
                let id = next.bindings[index].id.trim();
                (!next
                    .bindings
                    .iter()
                    .enumerate()
                    .any(|(other, binding)| other != index && binding.id.trim() == id))
                .then(|| next.bindings[index].id.clone())
            };
            let id = reuse.and_then(unique_id).unwrap_or_else(|| {
                let mut id = crate::trigger::mapping::ONBOARDING_PRIMARY_ID.to_string();
                let mut suffix = 2;
                while next.bindings.iter().any(|binding| binding.id.trim() == id) {
                    id = format!(
                        "{}-{suffix}",
                        crate::trigger::mapping::ONBOARDING_PRIMARY_ID
                    );
                    suffix += 1;
                }
                id
            });
            let binding = ShortcutBinding {
                id: id.clone(),
                action: if matches!(request.mode, PrimaryShortcutMode::Hold) {
                    ShortcutAction::HoldToRecord
                } else {
                    ShortcutAction::ToggleRecording
                },
                shortcut: String::new(),
                trigger: if matches!(request.mode, PrimaryShortcutMode::Hold) {
                    ShortcutTrigger::Hold
                } else {
                    ShortcutTrigger::Pressed
                },
                enabled: true,
                allow_risky_combo: false,
                trigger_kind: if matches!(request.mode, PrimaryShortcutMode::Hold) {
                    TriggerKind::ModifierHold
                } else {
                    TriggerKind::IsolatedTap
                },
                modifier: Some(modifier),
            };
            match reuse {
                Some(index) => next.bindings[index] = binding,
                None => next.bindings.push(binding),
            }
            Ok((String::new(), mode.to_string(), next))
        }
    }
}

/// Synchronize the recording guard from the successfully persisted mode.
pub(crate) fn sync_runtime_recording_mode(state: &AppState, mode: &str) {
    let recording_mode = match mode {
        "push_to_talk" => crate::RecordingMode::PushToTalk,
        _ => crate::RecordingMode::Toggle,
    };
    if let Ok(mut mode_guard) = state.recording_mode.lock() {
        *mode_guard = recording_mode;
        log::info!("Recording mode updated to: {:?}", recording_mode);
    }
}

/// The recording keys after choosing `request` as the primary: the one fix for
/// every stored shortcut that can't record. A separate push-to-talk key that
/// can't record is turned off, since the new primary records in its place,
/// and stored rows this version can't read are removed.
pub(crate) fn next_primary_keys(
    saved: &crate::trigger::policy::RecordingKeys,
    request: &SetPrimaryRecordingShortcutRequest,
) -> Result<crate::trigger::policy::RecordingKeys, String> {
    let (hotkey, recording_mode, bindings) = replace_primary(
        &saved.hotkey,
        &ShortcutSettings {
            bindings: saved.bindings.clone(),
        },
        request,
    )?;
    let ptt_records = saved.ptt_hotkey.as_deref().is_some_and(|ptt| {
        crate::trigger::validity::persisted_shortcut_status(
            crate::trigger::validity::StoredShortcut::Combo(ptt),
        )
        .is_ok()
    });
    Ok(crate::trigger::policy::RecordingKeys {
        hotkey,
        recording_mode,
        use_different_ptt_key: saved.use_different_ptt_key && ptt_records,
        bindings: bindings.bindings,
        unreadable_rows: 0,
        ..saved.clone()
    })
}

#[tauri::command]
pub async fn set_primary_recording_shortcut(
    app: AppHandle,
    request: SetPrimaryRecordingShortcutRequest,
) -> Result<EffectivePrimaryShortcut, String> {
    let primary = save_primary_recording_shortcut(&app, &request)?;
    if let Err(error) = crate::commands::settings::update_tray_menu(app.clone()).await {
        log::warn!("Failed to update tray menu after primary shortcut change: {error}");
    }
    let _ = app.emit("shortcut-settings-changed", ());
    Ok(primary)
}

/// Saves `request` as the primary and applies it: the save and the engine
/// rebuild of [`set_primary_recording_shortcut`].
pub(crate) fn save_primary_recording_shortcut<
    R: crate::commands::recording_runtime::RecordingRuntime,
>(
    app: &AppHandle<R>,
    request: &SetPrimaryRecordingShortcutRequest,
) -> Result<EffectivePrimaryShortcut, String> {
    let written = crate::trigger::policy::write_recording_keys(app, |saved| {
        next_primary_keys(saved, request)
    })?;
    rebuild_after_shortcut_save(app);
    Ok(effective_primary(
        &written.hotkey,
        &written.recording_mode,
        &written.bindings,
    ))
}

#[tauri::command]
pub fn list_shortcut_actions() -> Vec<ShortcutActionDefinition> {
    shortcut_action_definitions()
}

#[tauri::command]
pub fn update_shortcut_settings(
    app: AppHandle,
    settings: ShortcutSettings,
    expected: Option<ShortcutSettings>,
) -> Result<ShortcutSettings, String> {
    save_shortcut_settings(&app, settings, expected)
}

/// Saves the shortcut list and applies it: [`update_shortcut_settings`].
/// `expected` is the list the change was made to; when the saved list is no
/// longer that one, the whole-list write would undo a newer save, so it is
/// refused and nothing changes.
pub(crate) fn save_shortcut_settings<R: crate::commands::recording_runtime::RecordingRuntime>(
    app: &AppHandle<R>,
    settings: ShortcutSettings,
    expected: Option<ShortcutSettings>,
) -> Result<ShortcutSettings, String> {
    let written = crate::trigger::policy::write_recording_keys(app, |saved| {
        if expected
            .as_ref()
            .is_some_and(|expected| expected.bindings != saved.bindings)
        {
            return Err(crate::trigger::policy::SHORTCUTS_CHANGED.to_string());
        }
        Ok(crate::trigger::policy::RecordingKeys {
            bindings: settings.bindings,
            ..saved.clone()
        })
    })?;
    let sanitized = ShortcutSettings {
        bindings: written.bindings,
    };

    // Apply after the settings commit so runtime state reflects the durable source of truth.
    rebuild_after_shortcut_save(app);

    // Notify the frontend so an in-session binding change refreshes the in-app
    // bare-modifier fallback (and any other shortcut-derived state) without an
    // app restart.
    let _ = app.emit("shortcut-settings-changed", ());
    Ok(sanitized)
}

#[cfg(test)]
pub fn normalized_custom_shortcut_conflict(
    normalized_shortcut: &str,
    settings: &ShortcutSettings,
) -> Option<String> {
    settings
        .bindings
        .iter()
        .filter(|binding| binding.enabled)
        .find(|binding| normalize_shortcut_keys(&binding.shortcut) == normalized_shortcut)
        .map(|binding| binding.id.clone())
}

pub async fn latest_copyable_transcription_text(app: &AppHandle) -> Result<Option<String>, String> {
    let store = app
        .store("transcriptions")
        .map_err(|e| format!("Failed to open transcriptions store: {}", e))?;
    let mut entries: Vec<(String, serde_json::Value)> = Vec::new();
    for key in store.keys() {
        if let Some(value) = store.get(&key) {
            entries.push((key.to_string(), value));
        }
    }

    Ok(
        crate::menu::latest_copyable_transcription_id(&entries).and_then(|timestamp| {
            store.get(&timestamp).and_then(|value| {
                value
                    .get("text")
                    .and_then(|text| text.as_str().map(str::to_string))
            })
        }),
    )
}

/// Pure decision function: what should ai_enabled become?
/// Returns None if enabling is refused (no usable AI setup).
pub fn next_ai_enabled(current: bool, can_enable: bool) -> Option<bool> {
    if current {
        Some(false) // always allow disabling
    } else if can_enable {
        Some(true)
    } else {
        None // refuse to enable without a usable AI setup
    }
}

fn clean_dictation_options() -> serde_json::Value {
    serde_json::json!({ "preset": "CleanDictation" })
}

fn personal_dictation_options() -> serde_json::Value {
    serde_json::json!({ "preset": "PersonalDictation" })
}

/// Pure decision: when enabling Polish, should the stored global preset be
/// normalized to Clean? Clean is the only enabled global preset; reshaping is
/// selected through per-app rules. Any stored preset that does not already
/// resolve to Clean is normalized so a tray or shortcut enable cannot resurrect
/// PersonalDictation or a legacy global reshaping preset.
pub fn should_normalize_preset_to_clean_on_enable(stored_preset: Option<&str>) -> bool {
    match stored_preset {
        Some(preset) => {
            crate::ai::prompts::migrate_preset_str(preset, true)
                != crate::ai::prompts::EnhancementPreset::CleanDictation
        }
        None => false,
    }
}

fn stored_global_preset_needs_clean_normalization(app: &AppHandle) -> Result<bool, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let raw = store.get("enhancement_options").and_then(|value| {
        value
            .get("preset")
            .and_then(|p| p.as_str().map(String::from))
    });
    Ok(should_normalize_preset_to_clean_on_enable(raw.as_deref()))
}

pub async fn toggle_ai_formatting(app: AppHandle) -> Result<(), String> {
    // Shared CLI-aware readiness — the same gate the Polish screen uses.
    // Agent-CLI providers (Claude Code) are subscription-authenticated local
    // CLIs with no API key and no catalog model, so the previous
    // `has_api_key && !model.is_empty()` check permanently refused to enable
    // Polish for them from the tray or the shortcut. Cloud providers keep
    // their model + credential requirements.
    let can_enable = crate::commands::ai::has_ai_model_and_key(&app)?;
    let current = {
        let store = app.store("settings").map_err(|e| e.to_string())?;
        store
            .get("ai_enabled")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
    };

    match next_ai_enabled(current, can_enable) {
        Some(true) => {
            // Enabling ai_enabled alone is not enough to polish: the resolver
            // only runs AI when the effective preset requires it. A preset left
            // at PersonalDictation means "on but never polishing," and a stale
            // global reshaping preset (Notes/Message/…) would silently reshape.
            // Move the global preset in lockstep with the switch (mirrors the
            // Polish screen toggle) — Clean is the only "on" global preset now,
            // reshaping is per-app — so the tray/shortcut can't persist an
            // inert or legacy-reshaping state without the screen's migration.
            let normalize_to_clean = stored_global_preset_needs_clean_normalization(&app)?;
            crate::commands::settings::persist_settings_and_invalidate(
                &app,
                move |store| {
                    store.set("ai_enabled", serde_json::Value::Bool(true));
                    if store.has(crate::ai::starting_style::KEY) {
                        let options = crate::ai::starting_style::take_enabled_options(store);
                        store.set(
                            "enhancement_options",
                            serde_json::to_value(options).map_err(|e| e.to_string())?,
                        );
                    } else if normalize_to_clean {
                        store.set("enhancement_options", clean_dictation_options());
                    }
                    Ok(())
                },
                std::convert::identity,
            )
            .await?;
            crate::outcome::present(
                &app,
                crate::outcome::Scope::Session,
                crate::outcome::Outcome::Changed(crate::outcome::Changed::PolishOn),
            );
            let _ = crate::emit_to_window(&app, "main", "ai-enabled-changed", true);
        }
        Some(false) => {
            crate::commands::settings::persist_settings_and_invalidate(
                &app,
                |store| {
                    store.set("ai_enabled", serde_json::Value::Bool(false));
                    store.set("enhancement_options", personal_dictation_options());
                    Ok(())
                },
                std::convert::identity,
            )
            .await?;
            crate::outcome::present(
                &app,
                crate::outcome::Scope::Session,
                crate::outcome::Outcome::Changed(crate::outcome::Changed::PolishOff),
            );
            let _ = crate::emit_to_window(&app, "main", "ai-enabled-changed", false);
        }
        None => {
            crate::outcome::present(
                &app,
                crate::outcome::Scope::Session,
                crate::outcome::Outcome::Changed(crate::outcome::Changed::PolishNeedsSetup),
            );
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn validate_shortcut_settings(
    settings: ShortcutSettings,
    existing: &ExistingShortcutStrings,
) -> Result<ShortcutSettings, String> {
    prepare_shortcut_settings(settings, existing, &[])
        .map(|prepared| ShortcutSettings { bindings: prepared })
}

/// Like [`validate_shortcut_settings`], where `unchanged[i]` marks the i-th
/// known-action row as saved exactly as before: two such rows on one key were
/// both saved already, so they don't block saving something else.
pub(crate) fn validate_shortcut_settings_keeping(
    settings: ShortcutSettings,
    existing: &ExistingShortcutStrings,
    unchanged: &[bool],
) -> Result<ShortcutSettings, String> {
    prepare_shortcut_settings(settings, existing, unchanged)
        .map(|prepared| ShortcutSettings { bindings: prepared })
}

fn prepare_shortcut_settings(
    settings: ShortcutSettings,
    existing: &ExistingShortcutStrings,
    unchanged: &[bool],
) -> Result<Vec<ShortcutBinding>, String> {
    let mut seen_enabled = HashMap::new();
    let primary = existing
        .primary_hotkey
        .as_deref()
        .map(normalize_shortcut_keys)
        .filter(|value| !value.is_empty())
        .map(|value| trigger_dedup_key(&value));
    let ptt = existing
        .ptt_hotkey
        .as_deref()
        .map(normalize_shortcut_keys)
        .filter(|value| !value.is_empty())
        .map(|value| trigger_dedup_key(&value));

    // The primary recording hotkey and the push-to-talk hotkey must not resolve
    // to the SAME physical trigger. The retired OS shortcut registrar rejected
    // this; without the check engine_host would synthesize both a `primary` and a
    // `ptt` binding for one keypress. Compared on the resolved trigger, not the
    // raw string.
    if let (Some(primary_key), Some(ptt_key)) = (&primary, &ptt) {
        if primary_key == ptt_key {
            return Err("The recording hotkey and the push-to-talk hotkey are the \
                        same. Choose a different push-to-talk key."
                .to_string());
        }
    }

    let mut prepared = Vec::with_capacity(settings.bindings.len());
    let mut single_keys = 0;
    let mut new_single_keys = 0;
    for binding in settings.bindings {
        if binding.action == ShortcutAction::Unknown {
            continue;
        }
        let kept = unchanged.get(prepared.len()).copied().unwrap_or(false);
        // Counted as it will be stored: a kept row keeps its original spelling.
        let stored_shortcut = if kept {
            binding.shortcut.clone()
        } else {
            binding.shortcut.trim().to_string()
        };

        let sanitized = ShortcutBinding {
            id: binding.id.trim().to_string(),
            shortcut: binding.shortcut.trim().to_string(),
            ..binding
        };

        if sanitized.action == ShortcutAction::CommandMode
            && crate::trigger::mapping::to_trigger(&sanitized).is_none()
        {
            return Err("Command Mode requires a pressed key combination".into());
        }
        if sanitized.enabled {
            prepare_enabled_shortcut(
                &sanitized,
                &stored_shortcut,
                primary.as_deref(),
                ptt.as_deref(),
                &mut seen_enabled,
                kept,
            )?;
            if !stored_shortcut.is_empty()
                && is_single_key_shortcut(&normalize_shortcut_keys(&stored_shortcut))
            {
                single_keys += 1;
                if !kept {
                    new_single_keys += 1;
                }
            }
        }
        prepared.push(sanitized);
    }

    // Rows saved before the limit existed stay as they are; only a new or
    // changed single key is refused while the list is over the limit.
    if new_single_keys > 0 && single_keys > MAX_SINGLE_KEY_BINDINGS {
        return Err(format!(
            "You can set at most {} single-key shortcuts -- you have {}. \
             Disable or remove some single-key bindings.",
            MAX_SINGLE_KEY_BINDINGS, single_keys
        ));
    }

    Ok(prepared)
}

/// Canonical dedup/collision key for a NORMALIZED shortcut string, resolved
/// through the engine's `parse_combo` so platform-equivalent combos compare
/// equal (e.g. on Windows `CommandOrControl+A` and `Control+A` both resolve to
/// the same Control+A trigger). Falls back to the normalized string for inputs
/// the engine cannot parse. `ModSet` is a `u8` bitset so the trigger's `Debug`
/// is a stable canonical key.
fn trigger_dedup_key(normalized: &str) -> String {
    match crate::trigger::mapping::parse_combo(normalized) {
        Ok(trigger) => format!("{:?}", trigger),
        Err(_) => normalized.to_string(),
    }
}

/// `stored_shortcut` is the spelling that will be stored, which a kept row keeps
/// untrimmed; clashes are judged on it, since that is the key the engine installs.
fn prepare_enabled_shortcut(
    binding: &ShortcutBinding,
    stored_shortcut: &str,
    primary: Option<&str>,
    ptt: Option<&str>,
    seen_enabled: &mut HashMap<String, bool>,
    kept: bool,
) -> Result<(), String> {
    if binding.trigger_kind != TriggerKind::Combo {
        if !kept {
            crate::trigger::mapping::validate(binding)?;
        }
        return Ok(());
    }

    // A row saved exactly as before keeps working as it does; only its clash
    // with what changes now (the primary, push-to-talk or another row) counts.
    if !kept {
        validate_enabled_binding(binding)?;
        crate::trigger::mapping::validate(binding)?;
    }

    let normalized = normalize_shortcut_keys(stored_shortcut);
    // Dedup/collision on the RESOLVED trigger, not the raw string: on Windows
    // `CommandOrControl+A` and `Control+A` are distinct strings that parse_combo
    // collapses to one trigger, so a string compare would let both fire at once.
    let dedup_key = trigger_dedup_key(&normalized);

    if primary == Some(dedup_key.as_str()) {
        return Err(format!(
            "Shortcut '{}' duplicates the primary recording hotkey",
            binding.shortcut
        ));
    }
    if ptt == Some(dedup_key.as_str()) {
        return Err(format!(
            "Shortcut '{}' duplicates the push-to-talk hotkey",
            binding.shortcut
        ));
    }
    if let Some(seen_kept) = seen_enabled.insert(dedup_key, kept) {
        if kept && seen_kept {
            return Ok(());
        }
        return Err(format!(
            "Duplicate enabled shortcut binding: {}",
            binding.shortcut
        ));
    }

    if normalized == "Escape" && !kept {
        return Err("Escape is reserved for recording cancellation".to_string());
    }

    Ok(())
}

/// Reads the bindings and persists any legacy migration. The migration write
/// runs under the recording-keys writer lock and re-reads inside it, so it can't
/// overwrite a save made in between. It never asks the rule: it keeps the user's
/// keys and only changes their stored shape.
pub(crate) fn load_shortcut_settings<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> Result<ShortcutSettings, String> {
    let (settings, should_notice) =
        crate::trigger::policy::with_recording_keys_lock(|| migrate_stored_shortcut_settings(app))?;
    if should_notice {
        let message = "Formatting-mode shortcuts were retired.";
        crate::outcome::present(
            app,
            crate::outcome::Scope::Session,
            crate::outcome::Outcome::Changed(crate::outcome::Changed::ShortcutsRetired),
        );
        let _ = app.emit("shortcut-bindings-retired", message);
    }
    Ok(settings)
}

/// How many stored shortcut rows this version cannot read.
pub(crate) fn stored_unreadable_rows<R: tauri::Runtime>(app: &AppHandle<R>) -> usize {
    app.store("settings")
        .ok()
        .and_then(|store| store.get(SHORTCUT_BINDINGS_KEY))
        .and_then(|value| decode_shortcut_settings_value(value).ok())
        .map_or(0, |loaded| loaded.unreadable_rows)
}

/// Reads the bindings without writing anything, for callers that already hold
/// the recording-keys writer lock.
pub(crate) fn read_shortcut_settings<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> Result<ShortcutSettings, String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    match store.get(SHORTCUT_BINDINGS_KEY) {
        Some(value) => Ok(decode_shortcut_settings_value(value)?.settings),
        None => Ok(ShortcutSettings::default()),
    }
}

fn migrate_stored_shortcut_settings<R: tauri::Runtime>(
    app: &AppHandle<R>,
) -> Result<(ShortcutSettings, bool), String> {
    let store = app.store("settings").map_err(|e| e.to_string())?;
    let Some(value) = store.get(SHORTCUT_BINDINGS_KEY) else {
        return Ok((ShortcutSettings::default(), false));
    };
    let loaded = decode_shortcut_settings_value(value)?;
    let should_notice = loaded.dropped_unknown_actions
        && !store
            .get(RETIRED_FORMATTING_SHORTCUTS_NOTICE_KEY)
            .and_then(|value| value.as_bool())
            .unwrap_or(false);

    if loaded.migrated_tap_bindings || loaded.dropped_unknown_actions {
        let stored = store.get(SHORTCUT_BINDINGS_KEY);
        store.set(
            SHORTCUT_BINDINGS_KEY,
            stored_shortcut_value(&loaded.settings, stored.as_ref())?,
        );
    }
    if should_notice {
        store.set(
            RETIRED_FORMATTING_SHORTCUTS_NOTICE_KEY,
            serde_json::Value::Bool(true),
        );
    }
    if loaded.migrated_tap_bindings || loaded.dropped_unknown_actions || should_notice {
        store.save().map_err(|e| e.to_string())?;
    }
    Ok((loaded.settings, should_notice))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LoadedShortcutSettings {
    pub settings: ShortcutSettings,
    pub migrated_tap_bindings: bool,
    pub dropped_unknown_actions: bool,
    /// Stored rows this version cannot read; left out so the rest still record.
    pub unreadable_rows: usize,
}

pub(crate) fn decode_shortcut_settings_value(
    mut raw: serde_json::Value,
) -> Result<LoadedShortcutSettings, String> {
    let migrated_tap_bindings = migrate_legacy_tap_bindings(&mut raw);
    let rows = if raw.is_array() {
        raw.as_array()
    } else {
        raw.get("bindings").and_then(serde_json::Value::as_array)
    };
    let mut unreadable_rows = 0;
    let mut settings = match rows {
        Some(rows) => ShortcutSettings {
            bindings: rows
                .iter()
                .filter_map(|row| {
                    let binding = serde_json::from_value::<ShortcutBinding>(row.clone()).ok();
                    unreadable_rows += usize::from(binding.is_none());
                    binding
                })
                .collect(),
        },
        None => serde_json::from_value(raw).unwrap_or_else(|_| {
            unreadable_rows = 1;
            ShortcutSettings::default()
        }),
    };
    let original_len = settings.bindings.len();
    settings
        .bindings
        .retain(|binding| binding.action != ShortcutAction::Unknown);
    let dropped_unknown_actions = settings.bindings.len() != original_len;

    Ok(LoadedShortcutSettings {
        settings,
        migrated_tap_bindings,
        dropped_unknown_actions,
        unreadable_rows,
    })
}

/// `settings` as stored, keeping every row of `stored` this version cannot
/// read exactly as it was, so writing the list never deletes them.
pub(crate) fn stored_shortcut_value(
    settings: &ShortcutSettings,
    stored: Option<&serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let mut value = serde_json::to_value(settings)
        .map_err(|e| format!("Failed to serialize shortcut settings: {e}"))?;
    let rows = match stored {
        None => None,
        Some(stored) => Some(
            if stored.is_array() {
                stored.as_array()
            } else {
                stored.get("bindings").and_then(serde_json::Value::as_array)
            }
            .ok_or_else(|| {
                "Your saved shortcuts can't be read by this version. Choose a shortcut to replace them."
                    .to_string()
            })?,
        ),
    };
    let unreadable = rows.into_iter().flatten().filter(|row| {
        decode_shortcut_settings_value(serde_json::json!([row]))
            .is_ok_and(|loaded| loaded.unreadable_rows == 1)
    });
    if let Some(bindings) = value
        .get_mut("bindings")
        .and_then(serde_json::Value::as_array_mut)
    {
        bindings.extend(unreadable.cloned());
    }
    Ok(value)
}

/// The stored shortcut list with only `enabled` turned off on the row the decoder
/// lists at `decoded_index`. Every other byte of the stored value is kept.
pub(crate) fn disable_stored_binding(
    mut raw: serde_json::Value,
    decoded_index: usize,
) -> Option<serde_json::Value> {
    let rows = if raw.is_array() {
        raw.as_array_mut()?
    } else {
        raw.get_mut("bindings")?.as_array_mut()?
    };
    let raw_index = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| {
            decode_shortcut_settings_value(serde_json::json!([row]))
                .is_ok_and(|loaded| loaded.settings.bindings.len() == 1)
        })
        .nth(decoded_index)?
        .0;
    rows[raw_index]
        .as_object_mut()?
        .insert("enabled".to_string(), serde_json::Value::Bool(false));
    Some(raw)
}

fn migrate_legacy_tap_bindings(value: &mut serde_json::Value) -> bool {
    let Some(bindings) = (if value.is_array() {
        value.as_array_mut()
    } else {
        value
            .get_mut("bindings")
            .and_then(serde_json::Value::as_array_mut)
    }) else {
        return false;
    };

    let mut changed = false;
    for binding in bindings {
        let Some(object) = binding.as_object_mut() else {
            continue;
        };

        if object
            .get("trigger_kind")
            .and_then(serde_json::Value::as_str)
            == Some(concat!("double", "_tap"))
        {
            object.insert(
                "trigger_kind".to_string(),
                serde_json::Value::String("isolated_tap".to_string()),
            );
            changed = true;
        }
        if object.remove(concat!("double", "_tap_ms")).is_some() {
            changed = true;
        }
    }

    changed
}

fn validate_enabled_binding(binding: &ShortcutBinding) -> Result<(), String> {
    if binding.id.is_empty() {
        return Err("Shortcut binding id is required".to_string());
    }
    if binding.shortcut.is_empty() || binding.shortcut.len() > 100 {
        return Err(format!("Invalid shortcut for binding '{}'", binding.id));
    }

    validate_trigger_matches_action(binding)?;

    let normalized = normalize_shortcut_keys(&binding.shortcut);
    if allows_single_key(binding) {
        validate_key_combination_allowing_safe_single_key(&normalized)?;
    } else {
        validate_key_combination(&normalized)?;
    }

    Ok(())
}

fn validate_trigger_matches_action(binding: &ShortcutBinding) -> Result<(), String> {
    match (binding.action, binding.trigger) {
        (ShortcutAction::HoldToRecord, ShortcutTrigger::Hold) => Ok(()),
        (ShortcutAction::HoldToRecord, ShortcutTrigger::Pressed) => {
            Err("Hold-to-record shortcuts must use the hold trigger".to_string())
        }
        (_, ShortcutTrigger::Pressed) => Ok(()),
        (_, ShortcutTrigger::Hold) => {
            Err("Only hold-to-record shortcuts can use the hold trigger".to_string())
        }
    }
}

fn allows_single_key(binding: &ShortcutBinding) -> bool {
    binding.allow_risky_combo
}

/// Rebuild after a shortcut save without orphaning a key that is still held.
/// The rebuild ends holds of removed or changed bindings itself; a hold of an
/// unchanged binding keeps its owner, so the user's key-up still stops the
/// take normally. Owners of ids no longer installed are dropped, and a live
/// hold left with none ends without its key-up.
fn rebuild_after_shortcut_save<R: crate::commands::recording_runtime::RecordingRuntime>(
    app: &AppHandle<R>,
) {
    crate::trigger::engine_host::rebuild_engine_bindings(app);
    let app_state = app.state::<AppState>();
    if let Some(take) = forget_uninstalled_shortcut_owners(&app_state) {
        if let Some(app) = R::native(app) {
            crate::recording::hotkeys::stop_take_without_post_roll(app, take);
        }
    }
}

/// Drops hold and press owners whose binding is no longer installed. When that
/// leaves a live hold with no owner, it ends as [`end_hold_without_key_up`]
/// says and the take to stop is returned.
///
/// [`end_hold_without_key_up`]: crate::recording::hotkeys::end_hold_without_key_up
fn forget_uninstalled_shortcut_owners(app_state: &AppState) -> Option<u64> {
    let installed = |app_state: &AppState| -> HashSet<String> {
        app_state
            .engine_bindings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|binding| binding.engine_id.clone())
            .collect()
    };
    let pressed = installed(app_state);
    app_state
        .active_custom_pressed_bindings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|id| pressed.contains(id));
    // Read the live map under the hold lock: a newer save's hold is never
    // judged against this save's bindings.
    crate::recording::hotkeys::end_hold_without_key_up(app_state, |holds| {
        let installed = installed(app_state);
        let was_held = !holds.is_empty();
        holds.retain(|id| installed.contains(id));
        was_held && holds.is_empty()
    })
}

fn shortcut_action_definitions() -> Vec<ShortcutActionDefinition> {
    vec![
        ShortcutActionDefinition {
            action: ShortcutAction::ToggleRecording,
            label: "Toggle recording",
            description: "Start or stop recording with one press.",
            section: "Recording",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::HoldToRecord,
            label: "Hold to record",
            description: "Record while the shortcut is held.",
            section: "Recording",
            recommended_trigger: ShortcutTrigger::Hold,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::CommandMode,
            label: "Command Mode",
            description: "Edit selected text or generate new text with your own AI provider.",
            section: "Recording",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: false,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::DictateAndSend,
            label: "Dictate and send",
            description: "Start or stop a dictation that presses Enter after pasting.",
            section: "Recording",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::CancelRecording,
            label: "Cancel dictation",
            description: "Cancel the current recording.",
            section: "Recording",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::CopyLastTranscription,
            label: "Copy last transcript",
            description: "Copy the latest finished transcription to the clipboard.",
            section: "History",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::PasteLastTranscription,
            label: "Paste last transcript",
            description: "Paste the latest finished transcription into the active app.",
            section: "History",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::ToggleAiFormatting,
            label: "Polish on / off",
            description: "Turn Polish on or off.",
            section: "Polish",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::UndoPolish,
            label: "Undo Polish",
            description: "Restore the last pasted dictation without AI edits.",
            section: "Polish",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
        ShortcutActionDefinition {
            action: ShortcutAction::OpenDashboard,
            label: "Open Voicetypr",
            description: "Open the Voicetypr main window.",
            section: "App",
            recommended_trigger: ShortcutTrigger::Pressed,
            allows_single_key: true,
        },
    ]
}

#[cfg(test)]
mod hold_ownership_tests;

#[cfg(test)]
mod save_outcome_tests;

#[cfg(test)]
mod dictate_and_send_tests {
    use super::*;

    #[test]
    fn undo_polish_round_trips_under_polish() {
        let action = ShortcutAction::UndoPolish;
        assert_eq!(action.as_str(), "undo_polish");
        assert_eq!(
            ShortcutAction::from_persisted_action(action.as_str()),
            action
        );
        let row = list_shortcut_actions()
            .into_iter()
            .find(|r| r.action == action)
            .unwrap();
        assert_eq!(row.section, "Polish");
        assert_eq!(row.recommended_trigger, ShortcutTrigger::Pressed);
    }

    #[test]
    fn dictate_and_send_is_a_listed_recording_shortcut_that_saves_and_loads() {
        let row = list_shortcut_actions()
            .into_iter()
            .find(|row| row.action == ShortcutAction::DictateAndSend)
            .expect("the shortcut list offers Dictate and send");
        assert_eq!(row.label, "Dictate and send");
        assert_eq!(row.section, "Recording");
        assert_eq!(row.recommended_trigger, ShortcutTrigger::Pressed);
        let stored = ShortcutAction::DictateAndSend.as_str();
        assert_eq!(
            ShortcutAction::from_persisted_action(stored),
            ShortcutAction::DictateAndSend
        );
    }
}

#[cfg(test)]
mod primary_replacement_tests {
    use super::*;

    #[test]
    fn persisted_primary_mode_updates_the_recording_guard() {
        let state = AppState::new();
        *state.recording_mode.lock().unwrap() = crate::RecordingMode::PushToTalk;
        sync_runtime_recording_mode(&state, "toggle");
        assert_eq!(
            *state.recording_mode.lock().unwrap(),
            crate::RecordingMode::Toggle
        );
        sync_runtime_recording_mode(&state, "push_to_talk");
        assert_eq!(
            *state.recording_mode.lock().unwrap(),
            crate::RecordingMode::PushToTalk
        );
    }

    fn bare(id: &str, action: ShortcutAction, enabled: bool) -> ShortcutBinding {
        ShortcutBinding {
            id: id.into(),
            action,
            shortcut: String::new(),
            trigger: if action == ShortcutAction::HoldToRecord {
                ShortcutTrigger::Hold
            } else {
                ShortcutTrigger::Pressed
            },
            enabled,
            allow_risky_combo: false,
            trigger_kind: if action == ShortcutAction::HoldToRecord {
                TriggerKind::ModifierHold
            } else {
                TriggerKind::IsolatedTap
            },
            modifier: Some(ModifierSpec {
                modifier: ModifierKind::Alt,
                side: SideKind::Left,
            }),
        }
    }
    fn request(
        kind: PrimaryShortcutKind,
        value: &str,
        mode: PrimaryShortcutMode,
    ) -> SetPrimaryRecordingShortcutRequest {
        SetPrimaryRecordingShortcutRequest {
            kind,
            value: value.into(),
            mode,
        }
    }
    /// Settings' "Use suggested shortcut" after the user flips Hold to talk off:
    /// the saved mode follows the switch, not the lone modifier being replaced.
    #[test]
    fn combo_replacing_a_native_hold_saves_the_requested_mode() {
        let settings = ShortcutSettings {
            bindings: vec![bare(
                "onboarding-primary-hold",
                ShortcutAction::HoldToRecord,
                true,
            )],
        };
        assert_eq!(
            effective_primary("", "toggle", &settings.bindings).mode,
            "hold"
        );
        let (hotkey, mode, next) = replace_primary(
            "",
            &settings,
            &request(
                PrimaryShortcutKind::Combo,
                "CommandOrControl+Space",
                PrimaryShortcutMode::Toggle,
            ),
        )
        .unwrap();
        assert_eq!(hotkey, "CommandOrControl+Space");
        assert_eq!(mode, "toggle");
        assert!(!next.bindings[0].enabled);
    }
    /// The same save with the switch left on keeps hold, as Settings did before.
    #[test]
    fn combo_replacing_a_native_hold_keeps_hold_when_hold_is_requested() {
        let settings = ShortcutSettings {
            bindings: vec![bare(
                "onboarding-primary-hold",
                ShortcutAction::HoldToRecord,
                true,
            )],
        };
        let (_, mode, _) = replace_primary(
            "",
            &settings,
            &request(
                PrimaryShortcutKind::Combo,
                "CommandOrControl+Space",
                PrimaryShortcutMode::Hold,
            ),
        )
        .unwrap();
        assert_eq!(mode, "push_to_talk");
    }
    #[test]
    fn combo_replacement_disables_only_captured_primary() {
        let settings = ShortcutSettings {
            bindings: vec![
                bare("A", ShortcutAction::HoldToRecord, true),
                bare("B", ShortcutAction::ToggleRecording, true),
                ShortcutBinding {
                    id: "cancel".into(),
                    action: ShortcutAction::CancelRecording,
                    shortcut: "Escape".into(),
                    trigger: ShortcutTrigger::Pressed,
                    enabled: true,
                    allow_risky_combo: false,
                    trigger_kind: TriggerKind::Combo,
                    modifier: None,
                },
            ],
        };
        let (_, _, next) = replace_primary(
            "",
            &settings,
            &request(
                PrimaryShortcutKind::Combo,
                "CommandOrControl+Space",
                PrimaryShortcutMode::Hold,
            ),
        )
        .unwrap();
        assert!(!next.bindings[0].enabled);
        assert!(next.bindings[1].enabled);
        assert!(next.bindings[2].enabled);
    }
    #[test]
    fn bare_combo_bare_round_trip_reuses_id() {
        let empty = ShortcutSettings::default();
        let (_, _, first) = replace_primary(
            "",
            &empty,
            &request(
                PrimaryShortcutKind::BareModifier,
                "alt:left",
                PrimaryShortcutMode::Hold,
            ),
        )
        .unwrap();
        let (_, _, combo) = replace_primary(
            "",
            &first,
            &request(
                PrimaryShortcutKind::Combo,
                "CommandOrControl+Space",
                PrimaryShortcutMode::Hold,
            ),
        )
        .unwrap();
        let (_, _, second) = replace_primary(
            "CommandOrControl+Space",
            &combo,
            &request(
                PrimaryShortcutKind::BareModifier,
                "alt:right",
                PrimaryShortcutMode::Toggle,
            ),
        )
        .unwrap();
        assert_eq!(second.bindings.len(), 1);
        assert_eq!(second.bindings[0].id, "onboarding-primary-hold");
        assert_eq!(second.bindings[0].modifier.unwrap().side, SideKind::Right);
        assert!(second.bindings[0].enabled);
    }
    #[test]
    fn empty_and_disabled_only_resolve_backend_fallback() {
        for bindings in [
            vec![],
            vec![bare(
                "onboarding-primary-hold",
                ShortcutAction::HoldToRecord,
                false,
            )],
        ] {
            let effective = effective_primary("", "toggle", &bindings);
            assert_eq!(effective.hotkey.as_deref(), Some(FALLBACK_PRIMARY));
            assert!(effective.binding.is_none());
        }
    }

    /// A custom combo listed first shares the onboarding id. Saving a combo or
    /// a lone modifier as the primary changes only the shown modifier row.
    #[test]
    fn primary_saves_change_only_the_shown_row_when_an_unrelated_row_shares_its_id() {
        let custom = ShortcutBinding {
            id: "onboarding-primary-hold".into(),
            action: ShortcutAction::OpenDashboard,
            shortcut: "CommandOrControl+Shift+O".into(),
            trigger: ShortcutTrigger::Pressed,
            enabled: true,
            allow_risky_combo: false,
            trigger_kind: TriggerKind::Combo,
            modifier: None,
        };
        let settings = ShortcutSettings {
            bindings: vec![
                custom.clone(),
                bare(
                    "onboarding-primary-hold",
                    ShortcutAction::HoldToRecord,
                    true,
                ),
            ],
        };

        let (_, _, combo) = replace_primary(
            "",
            &settings,
            &request(
                PrimaryShortcutKind::Combo,
                "CommandOrControl+Space",
                PrimaryShortcutMode::Hold,
            ),
        )
        .unwrap();
        assert_eq!(combo.bindings.len(), 2);
        assert_eq!(combo.bindings[0], custom);
        assert!(!combo.bindings[1].enabled);

        let (_, _, lone) = replace_primary(
            "",
            &settings,
            &request(
                PrimaryShortcutKind::BareModifier,
                "alt:right",
                PrimaryShortcutMode::Toggle,
            ),
        )
        .unwrap();
        assert_eq!(lone.bindings.len(), 2);
        assert_eq!(lone.bindings[0], custom);
        assert_eq!(lone.bindings[1].trigger_kind, TriggerKind::IsolatedTap);
        assert_eq!(lone.bindings[1].modifier.unwrap().side, SideKind::Right);
        assert!(lone.bindings[1].enabled);
        assert_records_on_dispatch(&lone, 1);

        let (_, _, reenabled) = replace_primary(
            "CommandOrControl+Space",
            &combo,
            &request(
                PrimaryShortcutKind::BareModifier,
                "alt:left",
                PrimaryShortcutMode::Hold,
            ),
        )
        .unwrap();
        assert_eq!(reenabled.bindings.len(), 2);
        assert_eq!(reenabled.bindings[0], custom);
        assert!(reenabled.bindings[1].enabled);
        assert_records_on_dispatch(&reenabled, 1);

        let mut padded = bare(
            "onboarding-primary-hold",
            ShortcutAction::HoldToRecord,
            true,
        );
        padded.id = " onboarding-primary-hold ".into();
        let (_, _, saved) = replace_primary(
            "",
            &ShortcutSettings {
                bindings: vec![custom.clone(), padded],
            },
            &request(
                PrimaryShortcutKind::BareModifier,
                "alt:right",
                PrimaryShortcutMode::Hold,
            ),
        )
        .unwrap();
        assert_eq!(saved.bindings[0], custom);
        assert_ne!(saved.bindings[1].id.trim(), custom.id);
        assert_records_on_dispatch(&saved, 1);
    }

    /// Dispatch looks an id up by its first match; the saved modifier's id must
    /// resolve to that row's recording action.
    fn assert_records_on_dispatch(settings: &ShortcutSettings, row: usize) {
        let id = &settings.bindings[row].id;
        let dispatched = settings
            .bindings
            .iter()
            .find(|binding| binding.enabled && &binding.id == id)
            .unwrap();
        assert!(crate::trigger::mapping::is_onboarding_primary_id(id));
        assert!(matches!(
            dispatched.action,
            ShortcutAction::HoldToRecord | ShortcutAction::ToggleRecording
        ));
        assert_eq!(dispatched, &settings.bindings[row]);
    }
}

#[test]
fn command_mode_is_an_unbound_pressed_combo() {
    assert!(ShortcutSettings::default().bindings.is_empty());
    assert!(shortcut_action_definitions()
        .iter()
        .any(|d| d.action == ShortcutAction::CommandMode && !d.allows_single_key));
    let mut b:ShortcutBinding=serde_json::from_value(serde_json::json!({"action":"command_mode","shortcut":"Control+Alt+S","id":"command","trigger":"pressed","enabled":true,"allow_risky_combo":false})).unwrap();
    assert_eq!(serde_json::to_value(&b).unwrap()["action"], "command_mode");
    let valid = |b: &ShortcutBinding| {
        validate_shortcut_settings(
            ShortcutSettings {
                bindings: vec![b.clone()],
            },
            &Default::default(),
        )
        .is_ok()
    };
    assert!(valid(&b));
    b.trigger = ShortcutTrigger::Hold;
    assert!(!valid(&b));
    b.trigger = ShortcutTrigger::Pressed;
    b.trigger_kind = TriggerKind::IsolatedTap;
    assert!(!valid(&b));
}
