//! Pure, platform-neutral helpers for the Windows `WH_KEYBOARD_LL` consume
//! decision.
//!
//! The Windows backend funnels EVERY key — modifiers included — through one
//! low-level hook, so the "swallow this key?" decision must explicitly avoid
//! consuming bare modifiers. macOS needs no such guard: modifier transitions
//! arrive as `FlagsChanged` events on a branch that ALWAYS passes through
//! (`backend/macos.rs`). To keep that invariant unit-testable on macOS (the
//! `cfg(windows)` hook itself cannot compile here), the consume decision and
//! the raw-VK modifier predicate live in this ungated module, and the
//! `cfg(windows)` hook is a thin caller.

use crate::engine::ConsumeSet;
use crate::types::{KeySpec, ModSet, NamedKey, Side};

const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;
const VK_LSHIFT: u32 = 0xA0;
const VK_RSHIFT: u32 = 0xA1;
const VK_LCONTROL: u32 = 0xA2;
const VK_RCONTROL: u32 = 0xA3;
const VK_LMENU: u32 = 0xA4;
const VK_RMENU: u32 = 0xA5;
const LLKHF_EXTENDED: u32 = 0x01;
const RIGHT_SHIFT_SCAN_CODE: u32 = 0x36;

/// Whether a Windows virtual-key code is a modifier: the side-agnostic base
/// codes (`VK_SHIFT`/`VK_CONTROL`/`VK_MENU`) plus the left/right and Windows
/// (Meta) codes the low-level hook reports distinctly.
///
/// - `0x10` `VK_SHIFT`, `0x11` `VK_CONTROL`, `0x12` `VK_MENU` (Alt)
/// - `0x5B` `VK_LWIN`, `0x5C` `VK_RWIN`
/// - `0xA0..=0xA5` `VK_LSHIFT`/`VK_RSHIFT`/`VK_LCONTROL`/`VK_RCONTROL`/
///   `VK_LMENU`/`VK_RMENU`
pub(crate) fn is_modifier_vk(vk: u32) -> bool {
    matches!(
        vk,
        VK_SHIFT
            | VK_CONTROL
            | VK_MENU
            | 0x5B
            | 0x5C
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_LCONTROL
            | VK_RCONTROL
            | VK_LMENU
            | VK_RMENU
    )
}

/// Normalize Windows modifier VKs to side-specific [`NamedKey`] values.
///
/// Low-level hooks can report either side-specific modifier VKs (`0xA0..=0xA5`)
/// or generic `VK_SHIFT`/`VK_CONTROL`/`VK_MENU` (`0x10..=0x12`). Generic Control
/// and Alt use `LLKHF_EXTENDED` for the right-hand key; generic Shift uses scan
/// code `0x36` for right Shift. If those hints are absent or indeterminate, the
/// mapping defaults to the left side so a modifier event never falls through as
/// `KeySpec::Raw` and bypasses the matcher.
pub(crate) fn map_modifier_vk(
    vk: u32,
    scan_code: u32,
    flags: u32,
) -> Option<(KeySpec, Option<Side>)> {
    let extended = (flags & LLKHF_EXTENDED) != 0;
    let mapped = match vk {
        VK_LSHIFT => (NamedKey::ShiftLeft, Side::Left),
        VK_RSHIFT => (NamedKey::ShiftRight, Side::Right),
        VK_LCONTROL => (NamedKey::ControlLeft, Side::Left),
        VK_RCONTROL => (NamedKey::ControlRight, Side::Right),
        VK_LMENU => (NamedKey::AltLeft, Side::Left),
        VK_RMENU => (NamedKey::AltRight, Side::Right),
        VK_SHIFT if scan_code == RIGHT_SHIFT_SCAN_CODE => (NamedKey::ShiftRight, Side::Right),
        VK_SHIFT => (NamedKey::ShiftLeft, Side::Left),
        VK_CONTROL if extended => (NamedKey::ControlRight, Side::Right),
        VK_CONTROL => (NamedKey::ControlLeft, Side::Left),
        VK_MENU if extended => (NamedKey::AltRight, Side::Right),
        VK_MENU => (NamedKey::AltLeft, Side::Left),
        _ => return None,
    };
    Some((KeySpec::Named(mapped.0), Some(mapped.1)))
}

/// The virtual key the hook tracks a key event under. A generic
/// `VK_SHIFT`/`VK_CONTROL`/`VK_MENU` event is tracked as its side's code, as
/// [`map_modifier_vk`] maps it, so left and right never share a down bit and a
/// generic press pairs with a side-specific release.
pub(crate) fn tracked_vk(vk: u32, scan_code: u32, flags: u32) -> u32 {
    let extended = (flags & LLKHF_EXTENDED) != 0;
    match vk {
        VK_SHIFT if scan_code == RIGHT_SHIFT_SCAN_CODE => VK_RSHIFT,
        VK_SHIFT => VK_LSHIFT,
        VK_CONTROL if extended => VK_RCONTROL,
        VK_CONTROL => VK_LCONTROL,
        VK_MENU if extended => VK_RMENU,
        VK_MENU => VK_LMENU,
        _ => vk,
    }
}

/// Pure consume decision for a single key event.
///
/// Returns `true` (swallow via `LRESULT(1)`) ONLY for a non-repeat, non-modifier
/// key-DOWN whose exact `(mods, key)` is registered in `consume`. Key-ups,
/// auto-repeats, and — critically — ANY modifier virtual-key always pass through
/// (`false`). The raw event is still forwarded to the matcher upstream of this
/// call, so a modifier-hold / isolated-tap / double-tap trigger still observes
/// modifier presses even though they are never consumed.
///
/// Consuming a bare modifier (Control/Shift/Alt/Win) would globally swallow it
/// and break system shortcuts like Ctrl+C/Ctrl+V. `is_modifier_vk` is the
/// primary guard; `side.is_none()` (modifier events carry a side) is a
/// redundant secondary guard kept for robustness — it does NOT alone suffice,
/// because the generic `VK_SHIFT`/`VK_CONTROL`/`VK_MENU` codes (0x10/0x11/0x12)
/// are not side-specific and fall through `map_vk` with `side = None`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn should_consume_keydown(
    vk: u32,
    key: KeySpec,
    side: Option<Side>,
    down: bool,
    is_repeat: bool,
    mods: ModSet,
    consume: &ConsumeSet,
) -> bool {
    down && !is_repeat && !is_modifier_vk(vk) && side.is_none() && consume.consumes(key, mods)
}

/// Virtual-key codes, as a fixed 256-bit set: no allocation in the hook.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct KeyBits([u64; 4]);

impl KeyBits {
    pub(crate) fn contains(&self, vk: u32) -> bool {
        vk < 256 && self.0[(vk / 64) as usize] & (1 << (vk % 64)) != 0
    }

    pub(crate) fn insert(&mut self, vk: u32) {
        if vk < 256 {
            self.0[(vk / 64) as usize] |= 1 << (vk % 64);
        }
    }

    pub(crate) fn remove(&mut self, vk: u32) {
        if vk < 256 {
            self.0[(vk / 64) as usize] &= !(1 << (vk % 64));
        }
    }
}

/// What a key-down is, for the hook's own bookkeeping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyDown {
    /// A new press.
    Fresh,
    /// An auto-repeat of a key that is still held.
    Repeat,
    /// The hook had this key as down, but the OS says it was up before this
    /// event: its key-up never reached the hook (lock screen, UAC, secure
    /// desktop). The hook reports the missed key-up, then a fresh press.
    MissedUp,
}

/// What the OS says about a key before the event being processed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OsKey {
    Down,
    Up,
    /// The OS can't tell: `GetAsyncKeyState` reads "up" for every key while
    /// the input desktop is one this process can't see (secure desktop, lock
    /// screen).
    Unknown,
}

/// What the OS conditions for reading a key state were at one instant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReadConditions {
    /// Input is on the hook's desktop and this process may hook and journal
    /// on it.
    pub(crate) readable_desktop: bool,
    /// The foreground window and its process's integrity level.
    pub(crate) foreground: Option<(usize, u32)>,
}

/// What a zero `GetAsyncKeyState` read means. The OS also returns zero when
/// the call fails: input on another desktop, no hook or journal access to the
/// input desktop, or UIPI keeping this process from the foreground thread (a
/// foreground process of higher integrity). The read is bracketed by two
/// samples of those conditions; it is a definite "up" only when both samples
/// are the same and rule every reason out.
pub(crate) fn zero_key_state(
    before: ReadConditions,
    after: ReadConditions,
    own_integrity: Option<u32>,
) -> OsKey {
    match (before.foreground, own_integrity) {
        (Some((_, foreground)), Some(own))
            if before == after && before.readable_desktop && foreground <= own =>
        {
            OsKey::Up
        }
        _ => OsKey::Unknown,
    }
}

/// Classify a key-down. `held`: the hook has the key as down. `swallowed`:
/// the hook consumed its press, so the OS never recorded it as down and
/// cannot vouch for it (its repeats are trusted until one passes through).
/// `os` asks the OS, and is called only for a held, unswallowed key: inside a
/// low-level hook `GetAsyncKeyState` still reports the state from before the
/// event being processed. Only a definite "up" means a key-up was missed; an
/// unknown state never invents one.
pub(crate) fn classify_key_down(
    held: bool,
    swallowed: bool,
    os: impl FnOnce() -> OsKey,
) -> KeyDown {
    if !held {
        KeyDown::Fresh
    } else if swallowed || os() != OsKey::Up {
        KeyDown::Repeat
    } else {
        KeyDown::MissedUp
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Modifier, NamedKey};

    #[test]
    fn a_first_press_is_fresh_and_never_asks_the_os() {
        assert_eq!(
            classify_key_down(false, false, || panic!("no OS query for a new key")),
            KeyDown::Fresh
        );
    }

    #[test]
    fn a_held_key_the_os_still_has_down_is_a_repeat() {
        assert_eq!(
            classify_key_down(true, false, || OsKey::Down),
            KeyDown::Repeat
        );
    }

    #[test]
    fn a_held_key_the_os_had_up_lost_its_key_up() {
        // Ctrl held, Win+L: the key-up happened on the lock screen. The next
        // real Ctrl press must be a press again, not a swallowed "repeat".
        assert_eq!(
            classify_key_down(true, false, || OsKey::Up),
            KeyDown::MissedUp
        );
    }

    #[test]
    fn a_swallowed_key_is_trusted_without_asking_the_os() {
        // The OS never saw the consumed press, so it would read "up".
        assert_eq!(
            classify_key_down(true, true, || panic!("swallowed keys are not checked")),
            KeyDown::Repeat
        );
    }

    #[test]
    fn a_held_key_the_os_cannot_see_is_never_given_a_key_up() {
        // Secure desktop: GetAsyncKeyState reads "up" for everything.
        assert_eq!(
            classify_key_down(true, false, || OsKey::Unknown),
            KeyDown::Repeat
        );
    }

    #[test]
    fn a_zero_key_state_is_up_only_when_the_os_could_have_read_it() {
        const MEDIUM: u32 = 0x2000;
        const HIGH: u32 = 0x3000;
        let at = |readable_desktop, foreground| ReadConditions {
            readable_desktop,
            foreground,
        };
        let normal = at(true, Some((1, MEDIUM)));
        assert_eq!(zero_key_state(normal, normal, Some(MEDIUM)), OsKey::Up);
        // Same desktop, desktop rights granted, but an elevated window is in
        // front: UIPI makes the read fail with zero.
        let elevated = at(true, Some((2, HIGH)));
        assert_eq!(
            zero_key_state(elevated, elevated, Some(MEDIUM)),
            OsKey::Unknown
        );
        // Focus moved during the read: the samples can't say which held.
        assert_eq!(
            zero_key_state(elevated, normal, Some(MEDIUM)),
            OsKey::Unknown
        );
        assert_eq!(
            zero_key_state(normal, at(true, Some((3, MEDIUM))), Some(MEDIUM)),
            OsKey::Unknown
        );
        let away = at(false, Some((1, MEDIUM)));
        assert_eq!(zero_key_state(away, away, Some(MEDIUM)), OsKey::Unknown);
        assert_eq!(zero_key_state(normal, away, Some(MEDIUM)), OsKey::Unknown);
        let none = at(true, None);
        assert_eq!(zero_key_state(none, none, Some(MEDIUM)), OsKey::Unknown);
        assert_eq!(zero_key_state(normal, normal, None), OsKey::Unknown);
    }

    /// The hook's down set for a sequence of `(vk, scan, flags, down)`
    /// events, classifying each press the way the hook does with the OS
    /// agreeing a held key is still down.
    fn presses(events: &[(u32, u32, u32, bool)]) -> Vec<KeyDown> {
        let mut down = KeyBits::default();
        let mut seen = Vec::new();
        for &(vk, scan, flags, is_down) in events {
            let vk = tracked_vk(vk, scan, flags);
            if is_down {
                let kind = classify_key_down(down.contains(vk), false, || OsKey::Down);
                if kind == KeyDown::Fresh {
                    down.insert(vk);
                }
                seen.push(kind);
            } else {
                down.remove(vk);
            }
        }
        seen
    }

    #[test]
    fn a_generic_press_of_the_other_side_is_its_own_press() {
        // Right Ctrl held as generic VK_CONTROL (extended), then left Ctrl
        // pressed as generic VK_CONTROL: a new press, not a repeat.
        assert_eq!(
            presses(&[
                (VK_CONTROL, 0x1D, LLKHF_EXTENDED, true),
                (VK_CONTROL, 0x1D, 0, true)
            ]),
            vec![KeyDown::Fresh, KeyDown::Fresh]
        );
        // Releasing right Shift leaves left Shift held: its repeat stays a repeat.
        assert_eq!(
            presses(&[
                (VK_SHIFT, 0x2A, 0, true),
                (VK_SHIFT, RIGHT_SHIFT_SCAN_CODE, 0, true),
                (VK_SHIFT, RIGHT_SHIFT_SCAN_CODE, 0, false),
                (VK_SHIFT, 0x2A, 0, true),
            ]),
            vec![KeyDown::Fresh, KeyDown::Fresh, KeyDown::Repeat]
        );
    }

    #[test]
    fn a_generic_press_and_a_side_specific_release_pair_up() {
        let generic_alt = tracked_vk(VK_MENU, 0x38, 0);
        assert_eq!(generic_alt, tracked_vk(VK_LMENU, 0x38, 0));
        // Down as generic, up as VK_LMENU, down again: a fresh press.
        assert_eq!(
            presses(&[
                (VK_MENU, 0x38, 0, true),
                (VK_LMENU, 0x38, 0, false),
                (VK_MENU, 0x38, 0, true)
            ]),
            vec![KeyDown::Fresh, KeyDown::Fresh]
        );
        for vk in [0x41, 0x5B, VK_RCONTROL, 0x20] {
            assert_eq!(tracked_vk(vk, 0, LLKHF_EXTENDED), vk);
        }
    }

    #[test]
    fn key_bits_track_each_code_and_ignore_out_of_range() {
        let mut bits = KeyBits::default();
        bits.insert(VK_LCONTROL);
        bits.insert(0x5B);
        bits.insert(300);
        assert!(bits.contains(VK_LCONTROL) && bits.contains(0x5B));
        assert!(!bits.contains(VK_RCONTROL) && !bits.contains(300));
        bits.remove(VK_LCONTROL);
        assert!(!bits.contains(VK_LCONTROL) && bits.contains(0x5B));
    }

    /// A consume set containing exactly one bare single key, bypassing
    /// `ConsumeSet::from_bindings` (which now filters bare modifiers) so we can
    /// prove the VK-level guard saves us even if a bare-modifier `SingleKey`
    /// somehow entered the live consume set.
    fn single(key: NamedKey) -> ConsumeSet {
        ConsumeSet {
            singles: vec![KeySpec::Named(key)],
            combos: Vec::new(),
        }
    }

    #[test]
    fn modifier_vks_are_recognized() {
        // side-agnostic base codes
        for vk in [0x10u32, 0x11, 0x12] {
            assert!(is_modifier_vk(vk), "0x{:X} should be a modifier", vk);
        }
        // Windows / Meta keys
        for vk in [0x5Bu32, 0x5C] {
            assert!(is_modifier_vk(vk), "0x{:X} should be a modifier", vk);
        }
        // side-specific L/R modifiers
        for vk in [0xA0u32, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5] {
            assert!(is_modifier_vk(vk), "0x{:X} should be a modifier", vk);
        }
    }

    #[test]
    fn generic_modifier_vks_map_to_side_specific_keys() {
        assert_eq!(
            map_modifier_vk(VK_SHIFT, 0x2A, 0),
            Some((KeySpec::Named(NamedKey::ShiftLeft), Some(Side::Left))),
        );
        assert_eq!(
            map_modifier_vk(VK_SHIFT, RIGHT_SHIFT_SCAN_CODE, 0),
            Some((KeySpec::Named(NamedKey::ShiftRight), Some(Side::Right))),
        );
        assert_eq!(
            map_modifier_vk(VK_CONTROL, 0x1D, 0),
            Some((KeySpec::Named(NamedKey::ControlLeft), Some(Side::Left))),
        );
        assert_eq!(
            map_modifier_vk(VK_CONTROL, 0x1D, LLKHF_EXTENDED),
            Some((KeySpec::Named(NamedKey::ControlRight), Some(Side::Right))),
        );
        assert_eq!(
            map_modifier_vk(VK_MENU, 0x38, 0),
            Some((KeySpec::Named(NamedKey::AltLeft), Some(Side::Left))),
        );
        assert_eq!(
            map_modifier_vk(VK_MENU, 0x38, LLKHF_EXTENDED),
            Some((KeySpec::Named(NamedKey::AltRight), Some(Side::Right))),
        );
    }

    #[test]
    fn side_specific_modifier_vks_still_map_directly() {
        assert_eq!(
            map_modifier_vk(VK_LSHIFT, 0, 0),
            Some((KeySpec::Named(NamedKey::ShiftLeft), Some(Side::Left))),
        );
        assert_eq!(
            map_modifier_vk(VK_RSHIFT, 0, 0),
            Some((KeySpec::Named(NamedKey::ShiftRight), Some(Side::Right))),
        );
        assert_eq!(
            map_modifier_vk(VK_LCONTROL, 0, 0),
            Some((KeySpec::Named(NamedKey::ControlLeft), Some(Side::Left))),
        );
        assert_eq!(
            map_modifier_vk(VK_RCONTROL, 0, 0),
            Some((KeySpec::Named(NamedKey::ControlRight), Some(Side::Right))),
        );
        assert_eq!(
            map_modifier_vk(VK_LMENU, 0, 0),
            Some((KeySpec::Named(NamedKey::AltLeft), Some(Side::Left))),
        );
        assert_eq!(
            map_modifier_vk(VK_RMENU, 0, 0),
            Some((KeySpec::Named(NamedKey::AltRight), Some(Side::Right))),
        );
    }

    #[test]
    fn non_modifier_vks_are_not_recognized() {
        for vk in [
            0x41u32, // 'A'
            0x30,    // '0'
            0x77,    // VK_F8
            0x1B,    // VK_ESCAPE
            0x0D,    // VK_RETURN
            0x20,    // VK_SPACE
        ] {
            assert!(!is_modifier_vk(vk), "0x{:X} should NOT be a modifier", vk);
        }
    }

    #[test]
    fn modifier_vks_are_never_consumed_even_when_bound() {
        // The generic base codes (0x10/0x11/0x12) are the ones `side.is_none()`
        // alone would miss: prove the VK guard catches them too.
        for vk in [0x10u32, 0x11, 0x12] {
            assert!(
                !should_consume_keydown(
                    vk,
                    KeySpec::Raw(vk),
                    None,
                    true,
                    false,
                    ModSet::empty(),
                    &ConsumeSet {
                        singles: vec![KeySpec::Raw(vk)],
                        combos: Vec::new(),
                    },
                ),
                "generic modifier 0x{:X} must NEVER be consumed",
                vk
            );
        }
        // Every side-specific modifier family, each with a matching bare-modifier
        // SingleKey bound (the worst case the guard must defeat).
        for (vk, key, side) in [
            (0xA0u32, NamedKey::ShiftLeft, Side::Left),
            (0xA1, NamedKey::ShiftRight, Side::Right),
            (0xA2, NamedKey::ControlLeft, Side::Left),
            (0xA3, NamedKey::ControlRight, Side::Right),
            (0xA4, NamedKey::AltLeft, Side::Left),
            (0xA5, NamedKey::AltRight, Side::Right),
            (0x5B, NamedKey::MetaLeft, Side::Left),
            (0x5C, NamedKey::MetaRight, Side::Right),
        ] {
            assert!(
                !should_consume_keydown(
                    vk,
                    KeySpec::Named(key),
                    Some(side),
                    true,
                    false,
                    ModSet::empty(),
                    &single(key),
                ),
                "modifier 0x{:X} must NEVER be consumed even when bound",
                vk
            );
        }
    }

    #[test]
    fn non_modifier_single_keys_still_consume_when_bound() {
        // VK_F8 (0x77), bound as a SingleKey with no mods held → consume.
        assert!(should_consume_keydown(
            0x77,
            KeySpec::Named(NamedKey::F8),
            None,
            true,
            false,
            ModSet::empty(),
            &single(NamedKey::F8),
        ));
        // VK_ESCAPE (0x1B) → consume.
        assert!(should_consume_keydown(
            0x1B,
            KeySpec::Named(NamedKey::Escape),
            None,
            true,
            false,
            ModSet::empty(),
            &single(NamedKey::Escape),
        ));
    }

    #[test]
    fn keyups_and_repeats_never_consume() {
        let set = single(NamedKey::F8);
        // key-up (down = false) → pass through.
        assert!(!should_consume_keydown(
            0x77,
            KeySpec::Named(NamedKey::F8),
            None,
            false,
            false,
            ModSet::empty(),
            &set,
        ));
        // auto-repeat → pass through.
        assert!(!should_consume_keydown(
            0x77,
            KeySpec::Named(NamedKey::F8),
            None,
            true,
            true,
            ModSet::empty(),
            &set,
        ));
    }

    #[test]
    fn single_key_with_modifier_held_does_not_consume() {
        // A bound single key pressed while a modifier is held passes through
        // (mirrors `ConsumeSet::consumes`: singles require zero mods).
        assert!(!should_consume_keydown(
            0x77,
            KeySpec::Named(NamedKey::F8),
            None,
            true,
            false,
            ModSet::empty().with(Modifier::Shift),
            &single(NamedKey::F8),
        ));
    }
}
