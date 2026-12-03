//! The one rule for whether a recording shortcut may be saved on a platform.
//!
//! Every screen asks it through `check_recording_shortcut`, and every writer of a
//! recording shortcut calls it before saving, so a refused binding is never stored.

use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

use crate::commands::key_normalizer::{
    is_single_key_shortcut, is_typing_safe_single_key, normalize_shortcut_keys,
    validate_key_combination_allowing_safe_single_key,
};
use crate::commands::shortcuts::{
    ModifierKind, ShortcutAction, ShortcutBinding, SideKind, TriggerKind,
};

const WINDOWS_LONE_MODIFIER: &str =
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
            ShortcutAction::HoldToRecord | ShortcutAction::ToggleRecording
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
    if crate::trigger::mapping::parse_combo(&normalized).is_err() {
        return refuse(
            RefusalReason::Invalid,
            "Invalid shortcut format".to_string(),
        );
    }
    Verdict::Ok
}

/// Asks the rule about a recording combo that changes or becomes active. A key
/// that was already saved and active exactly as it is stays grandfathered.
pub fn check_changed_combo(
    next: &str,
    active_before: Option<&str>,
    platform: Platform,
) -> Result<(), String> {
    if active_before == Some(next) {
        return Ok(());
    }
    recording_shortcut_verdict(
        &RecordingShortcut::Combo {
            shortcut: next.to_string(),
        },
        platform,
    )
    .into_result()
}

/// Asks the rule about a shortcut the user has just captured.
#[tauri::command]
pub fn check_recording_shortcut(shortcut: RecordingShortcut) -> Verdict {
    recording_shortcut_verdict(&shortcut, Platform::current())
}

/// Refuses an enabled recording binding the rule rejects. A binding already saved
/// exactly as it is passes, so it keeps working and is never changed silently.
pub fn check_recording_bindings(
    next: &[ShortcutBinding],
    saved: &[ShortcutBinding],
    platform: Platform,
) -> Result<(), String> {
    next.iter()
        .filter(|binding| binding.enabled && !saved.contains(binding))
        .filter_map(RecordingShortcut::from_binding)
        .try_for_each(|shortcut| recording_shortcut_verdict(&shortcut, platform).into_result())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::shortcuts::{ModifierSpec, ShortcutTrigger, FALLBACK_PRIMARY};

    fn combo(shortcut: &str) -> RecordingShortcut {
        RecordingShortcut::Combo {
            shortcut: shortcut.to_string(),
        }
    }

    fn lone(gesture: Gesture) -> RecordingShortcut {
        RecordingShortcut::LoneModifier {
            modifier: ModifierKind::Alt,
            side: SideKind::Right,
            gesture,
        }
    }

    fn reason(verdict: Verdict) -> Option<RefusalReason> {
        match verdict {
            Verdict::Ok => None,
            Verdict::Refused { reason, .. } => Some(reason),
        }
    }

    fn lone_binding(id: &str, trigger_kind: TriggerKind) -> ShortcutBinding {
        let hold = trigger_kind == TriggerKind::ModifierHold;
        ShortcutBinding {
            id: id.to_string(),
            action: if hold {
                ShortcutAction::HoldToRecord
            } else {
                ShortcutAction::ToggleRecording
            },
            shortcut: String::new(),
            trigger: if hold {
                ShortcutTrigger::Hold
            } else {
                ShortcutTrigger::Pressed
            },
            enabled: true,
            allow_risky_combo: false,
            trigger_kind,
            modifier: Some(ModifierSpec {
                modifier: ModifierKind::Alt,
                side: SideKind::Right,
            }),
        }
    }

    #[test]
    fn windows_refuses_a_lone_modifier_tap_or_hold_and_suggests_control_space() {
        for gesture in [Gesture::Tap, Gesture::Hold] {
            assert_eq!(
                recording_shortcut_verdict(&lone(gesture), Platform::Windows),
                Verdict::Refused {
                    reason: RefusalReason::LoneModifierUnreliable,
                    message: WINDOWS_LONE_MODIFIER.to_string(),
                    suggested: Some("Control+Space".to_string()),
                }
            );
        }
    }

    #[test]
    fn macos_accepts_a_lone_modifier_tap_or_hold() {
        for gesture in [Gesture::Tap, Gesture::Hold] {
            assert_eq!(
                recording_shortcut_verdict(&lone(gesture), Platform::MacOs),
                Verdict::Ok
            );
        }
    }

    #[test]
    fn combos_and_safe_single_keys_follow_the_existing_validation_on_both_platforms() {
        for platform in [Platform::MacOs, Platform::Windows] {
            for ok in ["Alt+Space", "CommandOrControl+Shift+Space", "F5", "Numpad1"] {
                assert_eq!(
                    recording_shortcut_verdict(&combo(ok), platform),
                    Verdict::Ok,
                    "{ok}"
                );
            }
            assert_eq!(
                reason(recording_shortcut_verdict(&combo("A"), platform)),
                Some(RefusalReason::TypingKey)
            );
            assert_eq!(
                reason(recording_shortcut_verdict(&combo("Escape"), platform)),
                Some(RefusalReason::ReservedEscape)
            );
            for invalid in ["", "Alt", "Shift+A+B"] {
                assert_eq!(
                    reason(recording_shortcut_verdict(&combo(invalid), platform)),
                    Some(RefusalReason::Invalid),
                    "{invalid}"
                );
            }
        }
    }

    #[test]
    fn a_refusal_suggests_this_platforms_default_shortcut() {
        let Verdict::Refused { suggested, .. } =
            recording_shortcut_verdict(&combo("A"), Platform::current())
        else {
            panic!("a typing key must be refused");
        };
        assert_eq!(suggested.as_deref(), Some(FALLBACK_PRIMARY));
        let Verdict::Refused { suggested, .. } =
            recording_shortcut_verdict(&combo("A"), Platform::MacOs)
        else {
            panic!("a typing key must be refused");
        };
        assert_eq!(suggested.as_deref(), Some("Alt+Space"));
    }

    #[test]
    fn verdict_serializes_to_the_shape_the_screens_read() {
        assert_eq!(
            serde_json::to_value(Verdict::Ok).unwrap(),
            serde_json::json!({ "ok": true })
        );
        assert_eq!(
            serde_json::to_value(recording_shortcut_verdict(
                &lone(Gesture::Tap),
                Platform::Windows
            ))
            .unwrap(),
            serde_json::json!({
                "ok": false,
                "reason": "lone_modifier_unreliable",
                "message": WINDOWS_LONE_MODIFIER,
                "suggested": "Control+Space",
            })
        );
        let parsed: RecordingShortcut = serde_json::from_value(serde_json::json!({
            "kind": "lone_modifier", "modifier": "alt", "side": "right", "gesture": "hold"
        }))
        .unwrap();
        assert_eq!(parsed, lone(Gesture::Hold));
    }

    #[test]
    fn saving_shortcuts_on_windows_refuses_a_new_lone_modifier_recording_binding() {
        for kind in [TriggerKind::ModifierHold, TriggerKind::IsolatedTap] {
            assert_eq!(
                check_recording_bindings(&[lone_binding("new", kind)], &[], Platform::Windows),
                Err(WINDOWS_LONE_MODIFIER.to_string())
            );
            assert_eq!(
                check_recording_bindings(&[lone_binding("new", kind)], &[], Platform::MacOs),
                Ok(())
            );
        }
    }

    #[test]
    fn saving_shortcuts_on_windows_keeps_an_already_saved_lone_modifier() {
        let saved = lone_binding("onboarding-primary-hold", TriggerKind::ModifierHold);
        assert_eq!(
            check_recording_bindings(
                std::slice::from_ref(&saved),
                std::slice::from_ref(&saved),
                Platform::Windows
            ),
            Ok(())
        );
        let switched_to_tap = lone_binding("onboarding-primary-hold", TriggerKind::IsolatedTap);
        assert!(check_recording_bindings(&[switched_to_tap], &[saved], Platform::Windows).is_err());
    }

    #[test]
    fn a_recording_key_is_checked_when_it_changes_or_becomes_active() {
        for platform in [Platform::MacOs, Platform::Windows] {
            assert!(check_changed_combo("A", None, platform).is_err());
            assert!(check_changed_combo("Escape", Some("Alt+Space"), platform).is_err());
            assert_eq!(check_changed_combo("F5", None, platform), Ok(()));
            assert_eq!(check_changed_combo("A", Some("A"), platform), Ok(()));
        }
    }

    #[test]
    fn saving_shortcuts_ignores_disabled_and_non_recording_bindings() {
        let mut disabled = lone_binding("off", TriggerKind::ModifierHold);
        disabled.enabled = false;
        let mut paste = lone_binding("paste", TriggerKind::IsolatedTap);
        paste.action = ShortcutAction::PasteLastTranscription;
        assert_eq!(
            check_recording_bindings(&[disabled, paste], &[], Platform::Windows),
            Ok(())
        );
    }
}
