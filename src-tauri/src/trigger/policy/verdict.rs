use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

use crate::commands::key_normalizer::{
    is_single_key_shortcut, is_typing_safe_single_key, normalize_shortcut_keys,
    validate_key_combination_allowing_safe_single_key,
};
use crate::commands::shortcuts::{
    ModifierKind, ShortcutAction, ShortcutBinding, SideKind, TriggerKind,
};

pub(super) const WINDOWS_LONE_MODIFIER: &str =
    "Windows can miss a single key tap. Use Ctrl + Space or another two-key shortcut.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::MacOs
        }
    }

    fn default_recording_shortcut(self) -> &'static str {
        match self {
            Self::MacOs => "Alt+Space",
            Self::Windows => "Control+Space",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Gesture {
    Tap,
    Hold,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordingShortcut {
    Combo {
        shortcut: String,
    },
    LoneModifier {
        modifier: ModifierKind,
        side: SideKind,
        gesture: Gesture,
    },
}

impl RecordingShortcut {
    /// The recording shortcut a binding would save, or `None` when it does not record.
    pub fn from_binding(binding: &ShortcutBinding) -> Option<Self> {
        if !matches!(
            binding.action,
            ShortcutAction::HoldToRecord
                | ShortcutAction::ToggleRecording
                | ShortcutAction::DictateAndSend
                | ShortcutAction::CommandMode
        ) {
            return None;
        }
        let gesture = match binding.trigger_kind {
            TriggerKind::Combo => {
                return Some(Self::Combo {
                    shortcut: binding.shortcut.clone(),
                })
            }
            TriggerKind::ModifierHold => Gesture::Hold,
            TriggerKind::IsolatedTap => Gesture::Tap,
        };
        let spec = binding.modifier?;
        Some(Self::LoneModifier {
            modifier: spec.modifier,
            side: spec.side,
            gesture,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalReason {
    LoneModifierUnreliable,
    TypingKey,
    ReservedEscape,
    Invalid,
}

/// Serializes as `{ ok: true }` or `{ ok: false, reason, message, suggested }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Refused {
        reason: RefusalReason,
        message: String,
        suggested: Option<String>,
    },
}

impl Verdict {
    /// The refusal message as a writer's error.
    pub fn into_result(self) -> Result<(), String> {
        match self {
            Self::Ok => Ok(()),
            Self::Refused { message, .. } => Err(message),
        }
    }
}

impl Serialize for Verdict {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Ok => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("ok", &true)?;
                map.end()
            }
            Self::Refused {
                reason,
                message,
                suggested,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("ok", &false)?;
                map.serialize_entry("reason", reason)?;
                map.serialize_entry("message", message)?;
                map.serialize_entry("suggested", suggested)?;
                map.end()
            }
        }
    }
}

pub fn recording_shortcut_verdict(binding: &RecordingShortcut, platform: Platform) -> Verdict {
    let refuse = |reason, message: String| Verdict::Refused {
        reason,
        message,
        suggested: Some(platform.default_recording_shortcut().to_string()),
    };
    let shortcut = match binding {
        RecordingShortcut::LoneModifier { .. } => {
            return match platform {
                Platform::MacOs => Verdict::Ok,
                Platform::Windows => refuse(
                    RefusalReason::LoneModifierUnreliable,
                    WINDOWS_LONE_MODIFIER.to_string(),
                ),
            };
        }
        RecordingShortcut::Combo { shortcut } => shortcut,
    };
    let normalized = normalize_shortcut_keys(shortcut);
    if normalized.is_empty() || normalized.len() > 100 {
        return refuse(
            RefusalReason::Invalid,
            "Invalid shortcut format".to_string(),
        );
    }
    if normalized == "Escape" {
        return refuse(
            RefusalReason::ReservedEscape,
            "Escape is reserved for recording cancellation".to_string(),
        );
    }
    if let Err(message) = validate_key_combination_allowing_safe_single_key(&normalized) {
        let reason =
            if is_single_key_shortcut(&normalized) && !is_typing_safe_single_key(&normalized) {
                RefusalReason::TypingKey
            } else {
                RefusalReason::Invalid
            };
        return refuse(reason, message);
    }
    if let Err(unusable) = crate::trigger::validity::persisted_shortcut_status(
        crate::trigger::validity::StoredShortcut::Combo(&normalized),
    ) {
        return refuse(RefusalReason::Invalid, unusable.refusal().to_string());
    }
    Verdict::Ok
}
