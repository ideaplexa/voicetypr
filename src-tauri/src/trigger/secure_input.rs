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

/// A recording shortcut as registered: its engine id and its chord.
type Binding = (String, Trigger);

static DESIRED: Mutex<Vec<Binding>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
struct Registered {
    manager: GlobalHotKeyManager,
    epoch: u64,
    desired: Vec<Binding>,
    keys: Vec<(HotKey, Binding)>,
    /// Ids pressed and not yet released through this registration.
    down: Vec<Binding>,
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
fn suspend<K>(keys: &mut Vec<(K, Binding)>, down: &[Binding]) -> Vec<K> {
    let (kept, dropped): (Vec<_>, Vec<_>) = std::mem::take(keys)
        .into_iter()
        .partition(|(_, binding)| down.contains(binding));
    *keys = kept;
    dropped.into_iter().map(|(key, _)| key).collect()
}

/// The registered-hotkey calls a save makes, so the rebind can be tested
/// without Carbon.
trait Registrar {
    type Key;
    fn register(&self, trigger: Trigger) -> Option<Self::Key>;
    fn unregister(&self, key: Self::Key);
}

impl Registrar for GlobalHotKeyManager {
    type Key = HotKey;
    fn register(&self, trigger: Trigger) -> Option<HotKey> {
        register(self, trigger)
    }
    fn unregister(&self, key: HotKey) {
        if GlobalHotKeyManager::unregister(self, key).is_err() {
            log::warn!("Secure Input: fallback unregister failed");
        }
    }
}

/// Moves the registrations to `desired` the way the tap engine moves its
/// bindings: each desired shortcut keeps a registration of the same id and
/// chord, so a hold made through it lasts until its real key-up. The rest are
/// unregistered first, so they send nothing more; then `release` ends the ids
/// they held down, unless another chord on that id is still down; only then
/// can a replacement on the same id register and send its own press.
fn rebind<R: Registrar>(
    registrar: &R,
    keys: &mut Vec<(R::Key, Binding)>,
    down: &mut Vec<Binding>,
    desired: &[Binding],
    release: impl FnOnce(Vec<String>),
) {
    let mut unclaimed: Vec<Option<&Binding>> = desired.iter().map(Some).collect();
    let (kept, retired): (Vec<_>, Vec<_>) =
        std::mem::take(keys).into_iter().partition(|(_, binding)| {
            unclaimed
                .iter_mut()
                .find(|wanted| **wanted == Some(binding))
                .and_then(Option::take)
                .is_some()
        });
    *keys = kept;
    let mut ids = Vec::new();
    for (key, binding) in retired {
        registrar.unregister(key);
        let Some(at) = down.iter().position(|held| *held == binding) else {
            continue;
        };
        down.remove(at);
        if !down.iter().any(|(held, _)| *held == binding.0) {
            ids.push(binding.0);
        }
    }
    if !ids.is_empty() {
        release(ids);
    }
    for binding in unclaimed.into_iter().flatten() {
        if let Some(key) = registrar.register(binding.1) {
            keys.push((key, binding.clone()));
        }
    }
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

pub(crate) fn bindings(app: &AppHandle, triggers: &[Binding]) {
    let desired: Vec<_> = triggers
        .iter()
        .filter(|(_, t)| hotkey(*t).is_some())
        .cloned()
        .collect();
    let mut previous = DESIRED.lock().unwrap_or_else(|e| e.into_inner());
    if *previous == desired {
        return;
    }
    // From here a registration whose shortcut is no longer desired sends
    // nothing, until the main thread replaces it.
    *previous = desired;
    drop(previous);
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
        if let Some(old) = slot.as_mut().filter(|old| old.epoch == state.epoch) {
            // A save, or the end of a capture with a chord still held: keep
            // every unchanged registration and register the rest.
            if old.suspended || old.desired != desired {
                let Registered {
                    manager,
                    desired: before,
                    keys,
                    down,
                    suspended,
                    ..
                } = old;
                rebind(&*manager, keys, down, &desired, |ids| {
                    engine.release_fallback(ids)
                });
                *before = desired;
                *suspended = false;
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
                let Some((_, binding)) =
                    registered.keys.iter().find(|(key, _)| key.id() == event.id)
                else {
                    return false;
                };
                let binding = binding.clone();
                let phase = if event.state == HotKeyState::Pressed {
                    // A shortcut retired by a save never fires, even before
                    // the main thread unregisters it; its key-up still ends
                    // a press made before the save.
                    if !DESIRED
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains(&binding)
                    {
                        return false;
                    }
                    if !registered.down.contains(&binding) {
                        registered.down.push(binding.clone());
                    }
                    KeyPhase::Pressed
                } else {
                    let Some(at) = registered.down.iter().position(|held| *held == binding) else {
                        return false;
                    };
                    registered.down.remove(at);
                    KeyPhase::Released
                };
                let id = binding.0;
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
            .filter_map(|binding| Some((register(&manager, binding.1)?, binding.clone())))
            .collect();
        *slot = Some(Registered {
            manager,
            epoch: state.epoch,
            desired,
            keys,
            down: Vec::new(),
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
        let binding = |id: &str, key| (id.to_string(), chord(key));
        let mut keys = vec![
            (1, binding("primary", NamedKey::Space)),
            (2, binding("copy", NamedKey::C)),
            (3, binding("dashboard", NamedKey::D)),
        ];
        let down = vec![binding("primary", NamedKey::Space)];
        assert_eq!(suspend(&mut keys, &down), vec![2, 3]);
        assert_eq!(keys, vec![(1, binding("primary", NamedKey::Space))]);
        assert_eq!(suspend(&mut keys, &[]), vec![1]);
        assert!(keys.is_empty());
    }

    /// Carbon stand-in: numbers its registrations and logs every call.
    #[derive(Default)]
    struct FakeCarbon {
        next: Cell<u32>,
        calls: RefCell<Vec<String>>,
    }

    impl Registrar for FakeCarbon {
        type Key = u32;
        fn register(&self, trigger: Trigger) -> Option<u32> {
            self.next.set(self.next.get() + 1);
            self.calls
                .borrow_mut()
                .push(format!("register {} {trigger:?}", self.next.get()));
            Some(self.next.get())
        }
        fn unregister(&self, key: u32) {
            self.calls.borrow_mut().push(format!("unregister {key}"));
        }
    }

    fn chord(key: NamedKey) -> Trigger {
        Trigger::ComboExact {
            mods: keytrigger::ModSet::empty().with(Modifier::Alt),
            key: KeySpec::Named(key),
        }
    }

    #[test]
    fn saving_another_chord_keeps_a_held_registration_and_replaces_only_the_changed_one() {
        let carbon = FakeCarbon::default();
        let before = vec![
            ("hold#1".to_string(), chord(NamedKey::Space)),
            ("copy".to_string(), chord(NamedKey::C)),
            ("home".to_string(), chord(NamedKey::H)),
        ];
        let mut keys = vec![];
        let mut down = vec![];
        rebind(&carbon, &mut keys, &mut down, &before, |_| {
            panic!("nothing was registered before")
        });
        down.push(before[0].clone());
        down.push(before[1].clone());
        carbon.calls.borrow_mut().clear();

        let desired = vec![
            ("hold#1".to_string(), chord(NamedKey::Space)),
            ("copy".to_string(), chord(NamedKey::K)),
        ];
        rebind(&carbon, &mut keys, &mut down, &desired, |ids| {
            carbon.calls.borrow_mut().push(format!("release {ids:?}"))
        });

        assert_eq!(
            *carbon.calls.borrow(),
            vec![
                "unregister 2".to_string(),
                "unregister 3".to_string(),
                r#"release ["copy"]"#.to_string(),
                format!("register 4 {:?}", chord(NamedKey::K)),
            ],
            "the held chord is never unregistered, and the replaced one is gone before its replacement registers"
        );
        assert_eq!(keys, vec![(1, desired[0].clone()), (4, desired[1].clone())]);
        assert_eq!(down, vec![desired[0].clone()]);
    }

    #[test]
    fn two_shortcuts_on_one_id_are_rebound_by_their_chords() {
        let custom = ("primary".to_string(), chord(NamedKey::P));
        let old = ("primary".to_string(), chord(NamedKey::Space));
        let new = ("primary".to_string(), chord(NamedKey::K));
        let save_with = |held: &Binding| {
            let carbon = FakeCarbon::default();
            let mut keys = vec![];
            let mut down = vec![];
            rebind(
                &carbon,
                &mut keys,
                &mut down,
                &[custom.clone(), old.clone()],
                |_| {},
            );
            down.push(held.clone());
            carbon.calls.borrow_mut().clear();
            rebind(
                &carbon,
                &mut keys,
                &mut down,
                &[custom.clone(), new.clone()],
                |ids| carbon.calls.borrow_mut().push(format!("release {ids:?}")),
            );
            assert_eq!(keys, vec![(1, custom.clone()), (3, new.clone())]);
            (carbon.calls.take(), down)
        };

        let (calls, down) = save_with(&old);
        assert_eq!(
            calls,
            vec![
                "unregister 2".to_string(),
                r#"release ["primary"]"#.to_string(),
                format!("register 3 {:?}", chord(NamedKey::K)),
            ],
            "the retired chord was the one held: its id is released"
        );
        assert!(down.is_empty());

        let (calls, down) = save_with(&custom);
        assert_eq!(
            calls,
            vec![
                "unregister 2".to_string(),
                format!("register 3 {:?}", chord(NamedKey::K)),
            ],
            "the chord still held keeps its id held"
        );
        assert_eq!(down, vec![custom.clone()]);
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
