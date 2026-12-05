//! macOS public registered-hotkey fallback. Only runs on the native main loop.
//! No raw keys, app identities, owner PIDs or window contents are inspected.
use global_hotkey::{
    hotkey::{HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use keytrigger::{KeyPhase, KeySpec, Modifier, NamedKey, Trigger, TriggerEvent};
use std::{
    cell::{Cell, RefCell},
    sync::{
        atomic::{AtomicU32, Ordering},
        Mutex,
    },
};
use tauri::{AppHandle, Manager};

static DESIRED: Mutex<Vec<(String, Trigger)>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
struct Registered {
    manager: GlobalHotKeyManager,
    epoch: u64,
    desired: Vec<(String, Trigger)>,
    keys: Vec<(HotKey, String)>,
}
impl Drop for Registered {
    fn drop(&mut self) {
        for (key, _) in &self.keys {
            if self.manager.unregister(*key).is_err() {
                log::warn!("Secure Input: fallback unregister failed");
            }
        }
    }
}
thread_local! { static REGISTERED: RefCell<Option<Registered>> = const { RefCell::new(None) }; }
// Set while the fallback is unregistered for a capturing hotkey field, so
// registering it again does not repeat the Secure Input notice.
thread_local! { static SUSPENDED: Cell<bool> = const { Cell::new(false) }; }

#[derive(Debug, PartialEq, Eq)]
enum Registration {
    Off,
    /// A hotkey field captures keys: no chord may be swallowed by the OS.
    Suspended,
    On,
}

fn registration(state: keytrigger::SecureInputState, held: bool) -> Registration {
    match (state.enabled, held) {
        (false, _) => Registration::Off,
        (true, true) => Registration::Suspended,
        (true, false) => Registration::On,
    }
}

pub(crate) fn bindings(app: &AppHandle, triggers: &[(String, Trigger)]) {
    let desired: Vec<_> = triggers
        .iter()
        .filter(|(_, t)| hotkey(*t).is_some())
        .cloned()
        .collect();
    let mut previous = DESIRED.lock().unwrap_or_else(|e| e.into_inner());
    if *previous == desired {
        return;
    }
    *previous = desired;
    drop(previous);
    // Ordered BEFORE any replacement registration can emit: retire its epoch,
    // clear held ownership and request a stop, even for a same-id chord edit.
    app.state::<crate::AppState>()
        .trigger_engine
        .reconfigure_fallback();
    refresh(app);
}

/// Conservative first subset: Command/Control/Option plus Space, letter, digit
/// or F1-F20, with optional Shift. Shift-only typing chords stay unsupported.
/// Never register bare keys/modifiers, isolated taps, or clipboard actions.
fn hotkey(trigger: Trigger) -> Option<HotKey> {
    let Trigger::ComboExact {
        mods,
        key: KeySpec::Named(key),
    } = trigger
    else {
        return None;
    };
    if ![Modifier::Alt, Modifier::Control, Modifier::Meta]
        .iter()
        .any(|m| mods.contains(*m))
    {
        return None;
    }
    let name = format!("{key:?}");
    let code = match key {
        NamedKey::Space => "Space".to_string(),
        _ if name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase() => format!("Key{name}"),
        _ if name.starts_with("Digit") => name,
        _ if name
            .strip_prefix('F')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=20).contains(&n)) =>
        {
            name
        }
        _ => return None,
    }
    .parse()
    .ok()?;
    let mut mapped = Modifiers::empty();
    for (source, target) in [
        (Modifier::Alt, Modifiers::ALT),
        (Modifier::Control, Modifiers::CONTROL),
        (Modifier::Meta, Modifiers::META),
        (Modifier::Shift, Modifiers::SHIFT),
    ] {
        if mods.contains(source) {
            mapped.insert(target);
        }
    }
    Some(HotKey::new(Some(mapped), code))
}

pub(crate) fn refresh(app: &AppHandle) {
    let app = app.clone();
    let dispatch = app.clone();
    let _ = dispatch.run_on_main_thread(move || reconcile(&app));
}

fn reconcile(app: &AppHandle) {
    let engine = &app.state::<crate::AppState>().trigger_engine;
    let state = engine.secure_input_state();
    let held = engine.is_held();
    let desired = DESIRED.lock().unwrap_or_else(|e| e.into_inner()).clone();
    REGISTERED.with(|slot| {
        let mut slot = slot.borrow_mut();
        match registration(state, held) {
            Registration::Off => {
                slot.take();
                SUSPENDED.set(false);
                crate::outcome::clear_notice(app, crate::outcome::NoticeKind::SecureInput);
                return;
            }
            // The engine already released any fallback press made before the hold.
            Registration::Suspended => {
                if slot.take().is_none() && !SUSPENDED.get() {
                    crate::outcome::present_now(
                        app,
                        crate::outcome::Outcome::Ignored(crate::outcome::Ignored::SecureInput),
                    );
                }
                SUSPENDED.set(true);
                return;
            }
            Registration::On => {}
        }
        if slot
            .as_ref()
            .is_some_and(|old| old.epoch == state.epoch && old.desired == desired)
        {
            return;
        }
        slot.take();
        let app_events = app.clone();
        // The library's handler is installed once. Carbon invokes it on main.
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            REGISTERED.with(|slot| {
                let slot = slot.borrow();
                let Some(registered) = slot.as_ref() else {
                    return;
                };
                let Some((_, id)) = registered.keys.iter().find(|(key, _)| key.id() == event.id)
                else {
                    return;
                };
                let phase = if event.state == HotKeyState::Pressed {
                    KeyPhase::Pressed
                } else {
                    KeyPhase::Released
                };
                app_events
                    .state::<crate::AppState>()
                    .trigger_engine
                    .fallback_event(
                        TriggerEvent {
                            id: id.clone(),
                            phase,
                        },
                        registered.epoch,
                    );
            });
        }));
        let Ok(manager) = GlobalHotKeyManager::new() else {
            log::warn!("Secure Input: fallback registration unavailable");
            crate::outcome::present_now(
                app,
                crate::outcome::Outcome::Ignored(crate::outcome::Ignored::SecureInput),
            );
            return;
        };
        let mut keys = vec![];
        for (id, trigger) in &desired {
            let Some(mut key) = hotkey(*trigger) else {
                continue;
            };
            // Never reuse a Carbon event id: delayed events from a retired
            // registration cannot acquire the next route's epoch.
            key.id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
            if manager.register(key).is_ok() {
                keys.push((key, id.clone()));
            } else {
                log::warn!("Secure Input: fallback shortcut unavailable");
            }
        }
        *slot = Some(Registered {
            manager,
            epoch: state.epoch,
            desired,
            keys,
        });
        if !SUSPENDED.replace(false) {
            crate::outcome::present_now(
                app,
                crate::outcome::Outcome::Ignored(crate::outcome::Ignored::SecureInput),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_capturing_field_suspends_the_fallback_until_the_hold_ends() {
        let on = keytrigger::SecureInputState {
            enabled: true,
            epoch: 3,
        };
        let off = keytrigger::SecureInputState {
            enabled: false,
            epoch: 4,
        };
        assert_eq!(registration(on, true), Registration::Suspended);
        assert_eq!(registration(on, false), Registration::On);
        assert_eq!(registration(off, true), Registration::Off);
        assert_eq!(registration(off, false), Registration::Off);
    }

    #[test]
    fn fallback_only_registers_exact_modified_supported_keys() {
        let mods = keytrigger::ModSet::empty().with(Modifier::Alt);
        assert!(hotkey(Trigger::ComboExact {
            mods,
            key: KeySpec::Named(NamedKey::Space)
        })
        .is_some());
        for key in [NamedKey::A, NamedKey::Digit1, NamedKey::F20] {
            assert!(hotkey(Trigger::ComboExact {
                mods,
                key: KeySpec::Named(key)
            })
            .is_some());
        }
        for key in [NamedKey::Escape, NamedKey::AltRight, NamedKey::F21] {
            assert!(hotkey(Trigger::ComboExact {
                mods,
                key: KeySpec::Named(key)
            })
            .is_none());
        }
        assert!(hotkey(Trigger::SingleKey {
            key: KeySpec::Named(NamedKey::F8)
        })
        .is_none());
        assert!(hotkey(Trigger::ComboExact {
            mods: keytrigger::ModSet::empty().with(Modifier::Shift),
            key: KeySpec::Named(NamedKey::A),
        })
        .is_none());
        assert!(hotkey(Trigger::ModifierHold {
            modifier: Modifier::Alt,
            side: keytrigger::Side::Right
        })
        .is_none());
    }
}
