#[cfg(target_os = "windows")]
use std::sync::mpsc;
#[cfg(not(target_os = "windows"))]
use std::time::Instant;
#[cfg(target_os = "windows")]
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
use keytrigger::{KeyPhase, KeySpec, NamedKey, Trigger, TriggerEngine};
#[cfg(target_os = "windows")]
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VK_F24,
};

/// How long the hook may take to report the release before the take fails.
#[cfg(target_os = "windows")]
const HEARD_WITHIN: Duration = Duration::from_secs(2);

/// The hold key: F24 under a real keyboard hook, pressed and released by
/// injected input as a person's hold-to-talk key would be.
#[cfg(target_os = "windows")]
pub(super) struct HoldKey {
    engine: TriggerEngine,
    released: mpsc::Receiver<Instant>,
}

#[cfg(target_os = "windows")]
impl HoldKey {
    pub(super) fn start() -> Result<Self, String> {
        let engine = TriggerEngine::new();
        engine.set_bindings(vec![(
            "stop-probe".into(),
            Trigger::SingleKey {
                key: KeySpec::Named(NamedKey::F24),
            },
        )]);
        let (sender, released) = mpsc::channel();
        engine
            .start(move |event| {
                if event.phase == KeyPhase::Released {
                    let _ = sender.send(Instant::now());
                }
            })
            .map_err(|_| "stop-probe: keyboard hook start failed".to_string())?;
        // The hook thread installs its hook after start returns.
        std::thread::sleep(Duration::from_millis(300));
        Ok(Self { engine, released })
    }

    /// Press the key. It goes up again when the returned hold drops.
    pub(super) fn press(&self) -> Result<Held<'_>, String> {
        inject(false)?;
        Ok(Held {
            key: self,
            down: true,
        })
    }
}

#[cfg(target_os = "windows")]
impl Drop for HoldKey {
    fn drop(&mut self) {
        self.engine.stop();
    }
}

#[cfg(target_os = "windows")]
pub(super) struct Held<'a> {
    key: &'a HoldKey,
    down: bool,
}

#[cfg(target_os = "windows")]
impl Held<'_> {
    /// Release the key: when it was injected and when the hook reported
    /// it. A release the hook did not hear fails the take.
    pub(super) fn release(mut self) -> Result<(Instant, Option<Instant>), String> {
        while self.key.released.try_recv().is_ok() {}
        let released = Instant::now();
        inject(true)?;
        self.down = false;
        let heard = self
            .key
            .released
            .recv_timeout(HEARD_WITHIN)
            .map_err(|_| "stop-probe: keyboard hook did not hear the release".to_string())?;
        Ok((released, Some(heard)))
    }
}

#[cfg(target_os = "windows")]
impl Drop for Held<'_> {
    fn drop(&mut self) {
        if self.down {
            let _ = inject(true);
        }
    }
}

#[cfg(target_os = "windows")]
fn inject(up: bool) -> Result<(), String> {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_F24,
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    // SAFETY: one valid INPUT with its own size.
    let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
    if sent == 1 {
        Ok(())
    } else {
        Err("stop-probe: hold key injection failed".into())
    }
}

/// No hook elsewhere: the release is the scripted instant itself.
#[cfg(not(target_os = "windows"))]
pub(super) struct HoldKey;

#[cfg(not(target_os = "windows"))]
impl HoldKey {
    pub(super) fn start() -> Result<Self, String> {
        Ok(Self)
    }

    pub(super) fn press(&self) -> Result<Held, String> {
        Ok(Held)
    }
}

#[cfg(not(target_os = "windows"))]
pub(super) struct Held;

#[cfg(not(target_os = "windows"))]
impl Held {
    pub(super) fn release(self) -> Result<(Instant, Option<Instant>), String> {
        Ok((Instant::now(), None))
    }
}
