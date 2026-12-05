//! macOS public registered-hotkey fallback. Only runs on the native main loop.
//! No raw keys, app identities, owner PIDs or window contents are inspected.
use global_hotkey::{
    hotkey::{HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use keytrigger::{KeyPhase, KeySpec, Modifier, NamedKey, Trigger, TriggerEvent};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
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
    /// Ids pressed and not yet released through this registration.
    down: HashSet<String>,
    /// Cut back for a capturing hotkey field to the chords still held down.
    suspended: bool,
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

/// Takes out the registrations a capture can drop now: every chord not held
/// down. A chord pressed before the capture keeps its registration, so its real
/// release still arrives and a hold-to-record lasts until then.
fn suspend<K>(keys: &mut Vec<(K, String)>, down: &HashSet<String>) -> Vec<K> {
    let (kept, dropped): (Vec<_>, Vec<_>) = std::mem::take(keys)
        .into_iter()
        .partition(|(_, id)| down.contains(id));
    *keys = kept;
    dropped.into_iter().map(|(key, _)| key).collect()
}

fn register(manager: &GlobalHotKeyManager, trigger: Trigger) -> Option<HotKey> {
    let mut key = hotkey(trigger)?;
    // Never reuse a Carbon event id: delayed events from a retired
    // registration cannot acquire the next route's epoch.
    key.id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    if manager.register(key).is_ok() {
        Some(key)
    } else {
        log::warn!("Secure Input: fallback shortcut unavailable");
        None
    }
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
            Registration::Suspended => {
                let mut still_down = false;
                if let Some(registered) = slot.as_mut() {
                    let Registered {
                        manager,
                        keys,
                        down,
                        suspended,
                        ..
                    } = registered;
                    for key in suspend(keys, down) {
                        if manager.unregister(key).is_err() {
                            log::warn!("Secure Input: fallback unregister failed");
                        }
                    }
                    *suspended = true;
                    still_down = !keys.is_empty();
                } else if !SUSPENDED.get() {
                    crate::outcome::present_now(
                        app,
                        crate::outcome::Outcome::Ignored(crate::outcome::Ignored::SecureInput),
                    );
                }
                if !still_down {
                    slot.take();
                }
                SUSPENDED.set(true);
                return;
            }
            Registration::On => {}
        }
        if let Some(old) = slot
            .as_mut()
            .filter(|old| old.epoch == state.epoch && old.desired == desired)
        {
            // Back from a capture with a chord still held: keep its registration
            // and register the rest again.
            if old.suspended {
                for (id, trigger) in &desired {
                    if old.keys.iter().any(|(_, kept)| kept == id) {
                        continue;
                    }
                    if let Some(key) = register(&old.manager, *trigger) {
                        old.keys.push((key, id.clone()));
                    }
                }
                old.suspended = false;
                SUSPENDED.set(false);
            }
            return;
        }
        slot.take();
        let app_events = app.clone();
        // The library's handler is installed once. Carbon invokes it on main.
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            let ended_while_suspended = REGISTERED.with(|slot| {
                let mut slot = slot.borrow_mut();
                let Some(registered) = slot.as_mut() else {
                    return false;
                };
                let Some((_, id)) = registered.keys.iter().find(|(key, _)| key.id() == event.id)
                else {
                    return false;
                };
                let id = id.clone();
                let phase = if event.state == HotKeyState::Pressed {
                    registered.down.insert(id.clone());
                    KeyPhase::Pressed
                } else {
                    registered.down.remove(&id);
                    KeyPhase::Released
                };
                app_events
                    .state::<crate::AppState>()
                    .trigger_engine
                    .fallback_event(TriggerEvent { id, phase }, registered.epoch);
                phase == KeyPhase::Released && registered.suspended
            });
            // A chord kept through a capture is dropped once it is released.
            if ended_while_suspended {
                refresh(&app_events);
            }
        }));
        let Ok(manager) = GlobalHotKeyManager::new() else {
            log::warn!("Secure Input: fallback registration unavailable");
            crate::outcome::present_now(
                app,
                crate::outcome::Outcome::Ignored(crate::outcome::Ignored::SecureInput),
            );
            return;
        };
        let keys = desired
            .iter()
            .filter_map(|(id, trigger)| Some((register(&manager, *trigger)?, id.clone())))
            .collect();
        *slot = Some(Registered {
            manager,
            epoch: state.epoch,
            desired,
            keys,
            down: HashSet::new(),
            suspended: false,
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
    fn a_capture_keeps_only_the_chords_still_held_down() {
        let mut keys = vec![
            (1, "primary".to_string()),
            (2, "copy".to_string()),
            (3, "dashboard".to_string()),
        ];
        let down = HashSet::from(["primary".to_string()]);
        assert_eq!(suspend(&mut keys, &down), vec![2, 3]);
        assert_eq!(keys, vec![(1, "primary".to_string())]);
        assert_eq!(suspend(&mut keys, &HashSet::new()), vec![1]);
        assert!(keys.is_empty());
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
