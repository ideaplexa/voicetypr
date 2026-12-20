use crate::commands::shortcuts::{ShortcutAction, ShortcutBinding, TriggerKind};

use super::verdict::{recording_shortcut_verdict, Platform, RecordingShortcut};

/// Which rows of `next` arrived exactly as saved. Each saved row vouches for at
/// most one submitted row, and a row of an action this version drops never does.
pub(super) fn unchanged_rows(next: &[ShortcutBinding], saved: &[ShortcutBinding]) -> Vec<bool> {
    let mut unclaimed: Vec<Option<&ShortcutBinding>> = saved.iter().map(Some).collect();
    next.iter()
        .map(|binding| {
            binding.action != ShortcutAction::Unknown
                && unclaimed
                    .iter_mut()
                    .find(|stored| {
                        stored.is_some_and(|stored| stored.id == binding.id && stored == binding)
                    })
                    .and_then(Option::take)
                    .is_some()
        })
        .collect()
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

/// Refuses an enabled recording binding the rule rejects. A binding already saved
/// exactly as it is passes, so it keeps working and is never changed silently.
#[cfg(test)]
pub fn check_recording_bindings(
    next: &[ShortcutBinding],
    saved: &[ShortcutBinding],
    platform: Platform,
) -> Result<(), String> {
    check_claimed_recording_bindings(next, &unchanged_rows(next, saved), platform)
}

/// [`check_recording_bindings`] with each row's unchanged flag already decided.
pub(super) fn check_claimed_recording_bindings(
    next: &[ShortcutBinding],
    unchanged: &[bool],
    platform: Platform,
) -> Result<(), String> {
    next.iter()
        .zip(unchanged)
        .filter(|(binding, unchanged)| binding.enabled && !**unchanged)
        .map(|(binding, _)| binding)
        .try_for_each(|binding| {
            if binding.trigger_kind == TriggerKind::Combo {
                if let Err(unusable @ crate::trigger::validity::Unusable::NeverFires) =
                    crate::trigger::validity::persisted_shortcut_status(
                        crate::trigger::validity::StoredShortcut::Binding(binding),
                    )
                {
                    return Err(unusable.refusal().to_string());
                }
            }
            RecordingShortcut::from_binding(binding).map_or(Ok(()), |shortcut| {
                recording_shortcut_verdict(&shortcut, platform).into_result()
            })
        })
}
