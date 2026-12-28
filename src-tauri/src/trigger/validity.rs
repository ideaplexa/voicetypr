//! The one check of whether a stored recording shortcut can record. The engine
//! rebuild, the Recording page's resolver and the save rule all ask it, so they
//! agree on which stored shortcuts are usable.

use crate::commands::key_normalizer::normalize_shortcut_keys;
use crate::commands::shortcuts::{ShortcutBinding, TriggerKind};

/// A stored recording shortcut: the primary or push-to-talk combo string, or a
/// row of the shortcut list.
#[derive(Debug, Clone, Copy)]
pub(crate) enum StoredShortcut<'a> {
    Combo(&'a str),
    Binding(&'a ShortcutBinding),
}

/// Why a stored shortcut cannot record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Unusable {
    /// Empty, or a row whose kind, trigger, action or modifier don't fit together.
    Malformed,
    /// A key the engine cannot install, or no key besides modifiers.
    UnsupportedKey,
    /// Escape is kept for cancelling a recording.
    ReservedEscape,
    /// A key this computer's key source never reports, so it never fires.
    NeverFires,
}

impl Unusable {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::UnsupportedKey => "unsupported_key",
            Self::ReservedEscape => "reserved_escape",
            Self::NeverFires => "never_fires",
        }
    }

    /// Why saving a shortcut like this is refused, in the user's words.
    pub(crate) fn refusal(self) -> &'static str {
        match self {
            Self::NeverFires => "This computer never sends that key to apps, so it can't start a recording. Choose another key.",
            _ => "Invalid shortcut format",
        }
    }
}

/// Whether `shortcut` can record as stored.
pub(crate) fn persisted_shortcut_status(shortcut: StoredShortcut<'_>) -> Result<(), Unusable> {
    match shortcut {
        StoredShortcut::Combo(combo) => {
            if combo.trim().is_empty() {
                return Err(Unusable::Malformed);
            }
            installable(combo)
        }
        StoredShortcut::Binding(binding) => {
            if binding.trigger_kind == TriggerKind::Combo {
                if binding.id.trim().is_empty() {
                    return Err(Unusable::Malformed);
                }
                installable(&binding.shortcut)?;
                if normalize_shortcut_keys(&binding.shortcut) == "Escape" {
                    return Err(Unusable::ReservedEscape);
                }
                return Ok(());
            }
            crate::trigger::mapping::validate(binding).map_err(|_| Unusable::Malformed)
        }
    }
}

/// Whether the engine can install `combo` and this computer reports its key.
fn installable(combo: &str) -> Result<(), Unusable> {
    use keytrigger::Trigger;
    let trigger =
        crate::trigger::mapping::parse_combo(combo).map_err(|_| Unusable::UnsupportedKey)?;
    let key = match trigger {
        Trigger::Chord { key, .. }
        | Trigger::ComboExact { key, .. }
        | Trigger::SingleKey { key } => Some(key),
        _ => None,
    };
    if key.is_some_and(|key| !keytrigger::backend::can_fire(key)) {
        return Err(Unusable::NeverFires);
    }
    Ok(())
}

/// The stored recording shortcuts that cannot record, as the engine rebuild
/// found them. Kept for the screens that tell the user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StoredShortcutReport {
    /// The primary combo, when one is stored and cannot record.
    pub primary: Option<Unusable>,
    /// The separate push-to-talk combo, when it is in use and cannot record.
    pub push_to_talk: Option<Unusable>,
    /// Enabled rows of the shortcut list that cannot record, by id.
    pub rows: Vec<(String, Unusable)>,
    /// Stored rows this version cannot read at all.
    pub unreadable_rows: usize,
}

impl StoredShortcutReport {
    pub(crate) fn of(keys: &crate::trigger::policy::RecordingKeys, unreadable_rows: usize) -> Self {
        let combo =
            |shortcut: &str| persisted_shortcut_status(StoredShortcut::Combo(shortcut)).err();
        let push_to_talk = keys
            .ptt_hotkey
            .as_deref()
            .filter(|ptt| {
                crate::RecordingMode::from_setting(&keys.recording_mode)
                    == crate::RecordingMode::PushToTalk
                    && keys.use_different_ptt_key
                    && !ptt.trim().is_empty()
            })
            .and_then(combo);
        Self {
            primary: (!keys.hotkey.trim().is_empty())
                .then(|| combo(&keys.hotkey))
                .flatten(),
            push_to_talk,
            rows: keys
                .bindings
                .iter()
                .filter(|binding| binding.enabled)
                .filter_map(|binding| {
                    row_lost(binding).map(|unusable| (binding.id.clone(), unusable))
                })
                .collect(),
            unreadable_rows,
        }
    }

    fn is_clean(&self) -> bool {
        *self == Self::default()
    }
}

static REPORT_LOGGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Logs the first report that finds an unusable shortcut, once per run:
/// counts and reasons only, never a shortcut.
pub(crate) fn record(report: &StoredShortcutReport) {
    if report.is_clean() || REPORT_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let label = |unusable: Option<Unusable>| unusable.map_or("none", Unusable::label);
    log::warn!(
        "keytrigger: stored shortcuts not usable: primary={} push_to_talk={} rows={} unreadable_rows={}",
        label(report.primary),
        label(report.push_to_talk),
        report.rows.len(),
        report.unreadable_rows
    );
}

/// Why an enabled row is lost: it can't record and nothing covers for it. A
/// row on Escape is not lost, since Escape always cancels a recording.
pub(crate) fn row_lost(binding: &ShortcutBinding) -> Option<Unusable> {
    persisted_shortcut_status(StoredShortcut::Binding(binding))
        .err()
        .filter(|unusable| *unusable != Unusable::ReservedEscape)
}

/// Whether a stored row can record (an enabled row that passes the check).
pub(crate) fn binding_is_usable(binding: &ShortcutBinding) -> bool {
    persisted_shortcut_status(StoredShortcut::Binding(binding)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::shortcuts::{
        ModifierKind, ModifierSpec, ShortcutAction, ShortcutTrigger, SideKind,
    };

    fn row(
        kind: TriggerKind,
        shortcut: &str,
        trigger: ShortcutTrigger,
        action: ShortcutAction,
        modifier: bool,
    ) -> ShortcutBinding {
        ShortcutBinding {
            id: "row".into(),
            action,
            shortcut: shortcut.into(),
            trigger,
            enabled: true,
            allow_risky_combo: false,
            trigger_kind: kind,
            modifier: modifier.then_some(ModifierSpec {
                modifier: ModifierKind::Control,
                side: SideKind::Left,
            }),
        }
    }

    #[test]
    fn each_stored_shape_gets_one_answer() {
        use StoredShortcut::{Binding, Combo};
        use Unusable::*;
        let hold = ShortcutAction::HoldToRecord;
        let toggle = ShortcutAction::ToggleRecording;
        let cases: Vec<(&str, StoredShortcut<'_>, Result<(), Unusable>)> = vec![
            ("combo", Combo("CommandOrControl+Shift+Space"), Ok(())),
            ("single key", Combo("F13"), Ok(())),
            ("blank", Combo("  "), Err(Malformed)),
            ("unknown key", Combo("Alt+CapsLock"), Err(UnsupportedKey)),
            (
                "modifiers only",
                Combo("Control+Shift"),
                Err(UnsupportedKey),
            ),
        ];
        for (name, shortcut, expected) in cases {
            assert_eq!(persisted_shortcut_status(shortcut), expected, "{name}");
        }
        let never_fires = if cfg!(target_os = "macos") {
            Some("F21")
        } else if cfg!(target_os = "windows") {
            Some("Shift+NumpadEnter")
        } else {
            None
        };
        if let Some(combo) = never_fires {
            assert_eq!(persisted_shortcut_status(Combo(combo)), Err(NeverFires));
        }
        let rows = [
            (
                "hold a modifier",
                row(
                    TriggerKind::ModifierHold,
                    "",
                    ShortcutTrigger::Hold,
                    hold,
                    true,
                ),
                Ok(()),
            ),
            (
                "tap a modifier",
                row(
                    TriggerKind::IsolatedTap,
                    "",
                    ShortcutTrigger::Pressed,
                    toggle,
                    true,
                ),
                Ok(()),
            ),
            (
                "hold without its modifier",
                row(
                    TriggerKind::ModifierHold,
                    "",
                    ShortcutTrigger::Hold,
                    hold,
                    false,
                ),
                Err(Malformed),
            ),
            (
                "hold on the press trigger",
                row(
                    TriggerKind::ModifierHold,
                    "",
                    ShortcutTrigger::Pressed,
                    hold,
                    true,
                ),
                Err(Malformed),
            ),
            (
                "combo row",
                row(
                    TriggerKind::Combo,
                    "Alt+K",
                    ShortcutTrigger::Pressed,
                    toggle,
                    false,
                ),
                Ok(()),
            ),
            (
                "combo row on a literal space",
                row(
                    TriggerKind::Combo,
                    " ",
                    ShortcutTrigger::Pressed,
                    toggle,
                    false,
                ),
                Ok(()),
            ),
            (
                "combo row on Escape",
                row(
                    TriggerKind::Combo,
                    "Escape",
                    ShortcutTrigger::Pressed,
                    toggle,
                    false,
                ),
                Err(ReservedEscape),
            ),
            (
                "combo row with an unknown key",
                row(
                    TriggerKind::Combo,
                    "Alt+PrintScreen",
                    ShortcutTrigger::Pressed,
                    toggle,
                    false,
                ),
                Err(UnsupportedKey),
            ),
        ];
        for (name, binding, expected) in rows {
            assert_eq!(
                persisted_shortcut_status(Binding(&binding)),
                expected,
                "{name}"
            );
        }
    }
}
