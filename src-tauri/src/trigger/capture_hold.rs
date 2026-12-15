//! While a hotkey field in the main window captures keys, every shortcut is
//! held in the trigger engine: no key is swallowed, so each press reaches the
//! field, and no press fires its action. The field renews the hold; a hold
//! that is not renewed lapses, and the main window losing focus releases it.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keytrigger::TriggerEngine;
use tauri::{AppHandle, Manager};

use crate::state::app_state::AppState;

/// How long a hold lasts without a renewal. The field renews it every minute.
pub(crate) const CAPTURE_HOLD_LEASE: Duration = Duration::from_secs(120);

/// When a hotkey field last asked to hold every shortcut. The lease and the
/// engine change together under its lock, so a lapse can never undo a newer
/// renewal.
#[derive(Default)]
pub struct CaptureHold {
    lease: Mutex<Option<Instant>>,
}

impl CaptureHold {
    fn lease(&self) -> MutexGuard<'_, Option<Instant>> {
        self.lease.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hold (or renew) when a field captures in the focused main window, and
    /// release otherwise: a hold sent before the window lost focus must not
    /// outlive that blur. Returns whether shortcuts are now held.
    pub fn request(
        &self,
        engine: &TriggerEngine,
        active: bool,
        focused: bool,
        now: Instant,
    ) -> bool {
        let held = active && focused;
        let mut lease = self.lease();
        *lease = held.then_some(now);
        engine.set_held(held);
        held
    }

    /// Give every shortcut back. Returns whether a hold was in place.
    pub fn release(&self, engine: &TriggerEngine) -> bool {
        let mut lease = self.lease();
        if lease.take().is_none() {
            return false;
        }
        engine.set_held(false);
        true
    }

    /// Release a hold that was not renewed within the lease. Returns whether it lapsed.
    pub fn lapse(&self, engine: &TriggerEngine, now: Instant) -> bool {
        let mut lease = self.lease();
        if !lease.is_some_and(|at| now.saturating_duration_since(at) >= CAPTURE_HOLD_LEASE) {
            return false;
        }
        *lease = None;
        engine.set_held(false);
        true
    }
}

/// The main window lost focus or closed to the tray: whatever the field
/// believes, the shortcuts are given back; the field asks again on focus.
pub fn release_capture_hold(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.capture_hold.release(&state.trigger_engine) {
        hold_changed(app);
        log::info!("keytrigger: shortcuts released because the main window lost focus");
    }
}

/// The macOS Secure Input fallback registers chords with the OS, which would
/// swallow them from the field: it stands down while held and returns after.
fn hold_changed(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    crate::trigger::secure_input::refresh(app);
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

/// A hotkey field in the main window started or stopped capturing keys.
#[tauri::command]
pub fn set_hotkey_capture(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, AppState>,
    active: bool,
) -> Result<bool, String> {
    if window.label() != "main" {
        return Err("Only the main window can hold shortcuts".to_string());
    }
    let focused = window.is_focused().unwrap_or(false);
    let held = state
        .capture_hold
        .request(&state.trigger_engine, active, focused, Instant::now());
    hold_changed(window.app_handle());
    log::debug!(
        "keytrigger: shortcuts {}",
        if held {
            "held for a hotkey field"
        } else {
            "released"
        }
    );
    if held {
        let app = window.app_handle().clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(CAPTURE_HOLD_LEASE).await;
            let state = app.state::<AppState>();
            if state
                .capture_hold
                .lapse(&state.trigger_engine, Instant::now())
            {
                hold_changed(&app);
                log::warn!("keytrigger: shortcut hold lapsed without a renewal");
            }
        });
    }
    Ok(held)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::sync::Arc;

    use keytrigger::{
        Control, KeyEventSource, KeySpec, ModSet, Modifier, Msg, NamedKey, RawKeyEvent,
        ReadySignal, Side,
    };

    use super::*;
    use crate::commands::shortcuts::{
        ShortcutAction, ShortcutBinding, ShortcutTrigger, TriggerKind,
    };
    use crate::trigger::mapping::installed_trigger;

    fn combo(id: &str, action: ShortcutAction, shortcut: &str) -> ShortcutBinding {
        ShortcutBinding {
            id: id.to_string(),
            action,
            shortcut: shortcut.to_string(),
            trigger: ShortcutTrigger::Pressed,
            enabled: true,
            allow_risky_combo: false,
            trigger_kind: TriggerKind::Combo,
            modifier: None,
        }
    }

    fn primary() -> ShortcutBinding {
        combo(
            "primary",
            ShortcutAction::ToggleRecording,
            "CommandOrControl+Shift+Space",
        )
    }

    fn copy_last() -> ShortcutBinding {
        combo(
            "copy-last",
            ShortcutAction::CopyLastTranscription,
            "Control+Alt+C",
        )
    }

    fn open_dashboard() -> ShortcutBinding {
        combo("dashboard", ShortcutAction::OpenDashboard, "Control+Alt+D")
    }

    fn command_or_control() -> NamedKey {
        if cfg!(target_os = "macos") {
            NamedKey::MetaLeft
        } else {
            NamedKey::ControlLeft
        }
    }

    fn primary_mods() -> ModSet {
        let platform = if cfg!(target_os = "macos") {
            Modifier::Meta
        } else {
            Modifier::Control
        };
        ModSet::empty().with(platform).with(Modifier::Shift)
    }

    fn key(key: NamedKey, side: Option<Side>, down: bool) -> Msg {
        Msg::Raw(RawKeyEvent {
            key: KeySpec::Named(key),
            side,
            down,
            is_repeat: false,
        })
    }

    /// One full press of `mods` + `main`.
    fn chord(mods: &[NamedKey], main: NamedKey) -> Vec<Msg> {
        let mut script: Vec<Msg> = mods
            .iter()
            .map(|&modifier| key(modifier, Some(Side::Left), true))
            .collect();
        script.push(key(main, None, true));
        script.push(key(main, None, false));
        for &modifier in mods.iter().rev() {
            script.push(key(modifier, Some(Side::Left), false));
        }
        script
    }

    /// A source that sends only what the test feeds it.
    struct FedSource {
        feed: std::sync::Mutex<Option<mpsc::Receiver<Msg>>>,
        stop: AtomicBool,
    }

    impl KeyEventSource for FedSource {
        fn run(
            &self,
            tx: mpsc::Sender<Msg>,
            ready: ReadySignal,
            _consume: Arc<arc_swap::ArcSwap<keytrigger::ConsumeSet>>,
        ) {
            ready.ok();
            let feed = self.feed.lock().unwrap().take().expect("fed once");
            while !self.stop.load(Ordering::SeqCst) {
                match feed.recv_timeout(Duration::from_millis(5)) {
                    Ok(msg) => {
                        if tx.send(msg).is_err() {
                            return;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                }
            }
        }
        fn request_stop(&self) {
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    /// A running engine the test feeds keys to; nothing here waits on time.
    struct Fed {
        feed: mpsc::Sender<Msg>,
        fences: mpsc::Receiver<Vec<String>>,
    }

    impl Fed {
        fn start(engine: &TriggerEngine) -> Self {
            let (feed, feed_rx) = mpsc::channel();
            let (fence_tx, fences) = mpsc::channel();
            let presses = Arc::new(std::sync::Mutex::new(Vec::new()));
            let sink = Arc::clone(&presses);
            engine
                .start_with_source_and_status(
                    Arc::new(FedSource {
                        feed: std::sync::Mutex::new(Some(feed_rx)),
                        stop: AtomicBool::new(false),
                    }),
                    move |te| {
                        if te.phase == keytrigger::KeyPhase::Pressed {
                            sink.lock().unwrap().push(te.id);
                        }
                    },
                    move |state| {
                        if state.enabled {
                            let _ = fence_tx.send(presses.lock().unwrap().clone());
                        }
                    },
                )
                .expect("start");
            Self { feed, fences }
        }

        /// Feeds `keys`, then a fence, and returns every press that fired so
        /// far once the dispatcher has handled them all (the channel keeps
        /// their order). The fence turns Secure Input on and off again, which
        /// resets the matcher, so feed it with no key held.
        fn play(&self, keys: Vec<Msg>) -> Vec<String> {
            for msg in keys {
                self.feed.send(msg).expect("source running");
            }
            self.feed
                .send(Msg::Control(Control::SecureInput(true)))
                .expect("source running");
            let fired = self
                .fences
                .recv_timeout(Duration::from_secs(30))
                .expect("dispatcher reached the fence");
            self.feed
                .send(Msg::Control(Control::SecureInput(false)))
                .expect("source running");
            fired
        }
    }

    fn engine_with(bindings: &[ShortcutBinding]) -> TriggerEngine {
        let engine = TriggerEngine::new();
        engine.set_bindings(
            bindings
                .iter()
                .map(|b| (b.id.clone(), installed_trigger(b).expect("installable")))
                .collect(),
        );
        engine
    }

    /// Start `engine`, hold for a capturing field when `capturing`, then
    /// press `keys` and return the presses that fired.
    fn fired(
        engine: &TriggerEngine,
        hold: &CaptureHold,
        capturing: bool,
        keys: Vec<Msg>,
    ) -> (Fed, Vec<String>) {
        let fed = Fed::start(engine);
        if capturing {
            assert!(hold.request(engine, true, true, Instant::now()));
        }
        let fired = fed.play(keys);
        (fed, fired)
    }

    #[test]
    fn a_capturing_field_gets_the_recording_shortcut_and_nothing_fires() {
        let script = || {
            chord(
                &[command_or_control(), NamedKey::ShiftLeft],
                NamedKey::Space,
            )
        };
        let idle = engine_with(&[primary()]);
        assert_eq!(
            fired(&idle, &CaptureHold::default(), false, script()).1,
            ["primary"]
        );
        assert!(idle.consumes(KeySpec::Named(NamedKey::Space), primary_mods()));
        idle.stop();

        let engine = engine_with(&[primary()]);
        let hold = CaptureHold::default();
        assert!(fired(&engine, &hold, true, script()).1.is_empty());
        assert!(!engine.consumes(KeySpec::Named(NamedKey::Space), primary_mods()));
        engine.stop();
    }

    #[test]
    fn copy_last_and_open_dashboard_fire_nothing_while_a_field_captures() {
        let script = || {
            let mods = [NamedKey::ControlLeft, NamedKey::AltLeft];
            let mut script = chord(&mods, NamedKey::C);
            script.extend(chord(&mods, NamedKey::D));
            script
        };
        let control_alt = ModSet::empty().with(Modifier::Control).with(Modifier::Alt);
        let bindings = [copy_last(), open_dashboard()];

        let idle = engine_with(&bindings);
        assert_eq!(
            fired(&idle, &CaptureHold::default(), false, script()).1,
            ["copy-last", "dashboard"]
        );
        idle.stop();

        let engine = engine_with(&bindings);
        let hold = CaptureHold::default();
        let (fed, presses) = fired(&engine, &hold, true, script());
        assert!(presses.is_empty());
        assert!(!engine.consumes(KeySpec::Named(NamedKey::C), control_alt));
        assert!(!engine.consumes(KeySpec::Named(NamedKey::D), control_alt));

        assert!(hold.release(&engine));
        fed.play(Vec::new());
        assert!(engine.consumes(KeySpec::Named(NamedKey::C), control_alt));
        assert!(engine.consumes(KeySpec::Named(NamedKey::D), control_alt));
        engine.stop();
    }

    #[test]
    fn a_hold_that_is_not_renewed_lapses() {
        let engine = engine_with(&[primary()]);
        let hold = CaptureHold::default();
        let start = Instant::now();
        assert!(hold.request(&engine, true, true, start));
        assert!(!hold.lapse(
            &engine,
            start + CAPTURE_HOLD_LEASE - Duration::from_millis(1)
        ));
        assert!(engine.is_held());

        let renewed = start + Duration::from_secs(60);
        assert!(hold.request(&engine, true, true, renewed));
        assert!(!hold.lapse(&engine, start + CAPTURE_HOLD_LEASE));
        assert!(engine.is_held());

        assert!(hold.lapse(&engine, renewed + CAPTURE_HOLD_LEASE));
        assert!(!engine.is_held());
        assert!(!hold.release(&engine));
    }

    #[test]
    fn capture_cannot_be_set_without_focus() {
        let engine = engine_with(&[primary()]);
        let hold = CaptureHold::default();
        assert!(!hold.request(&engine, true, false, Instant::now()));
        assert!(!engine.is_held());

        assert!(hold.request(&engine, true, true, Instant::now()));
        assert!(!hold.request(&engine, true, false, Instant::now()));
        assert!(!engine.is_held());
        assert!(!hold.release(&engine));
    }

    #[test]
    fn losing_focus_gives_every_shortcut_back() {
        let engine = engine_with(&[primary()]);
        let hold = CaptureHold::default();
        assert!(hold.request(&engine, true, true, Instant::now()));
        assert!(hold.release(&engine));
        assert!(!engine.is_held());
        assert!(!hold.lapse(&engine, Instant::now() + CAPTURE_HOLD_LEASE));
    }
}
