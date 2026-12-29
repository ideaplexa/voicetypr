use std::collections::HashSet;

use keytrigger::KeyPhase;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutAction {
    ToggleRecording,
    HoldToRecord,
    /// Engine only. Stored modifier rows keep their compatible hold representation.
    HybridRecording,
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
    pub(super) fn from_persisted_action(action: &str) -> Self {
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

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::ToggleRecording => "toggle_recording",
            Self::HoldToRecord | Self::HybridRecording => "hold_to_record",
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
        KeyPhase::Released | KeyPhase::Cancelled => {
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
        KeyPhase::Released | KeyPhase::Cancelled => {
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
