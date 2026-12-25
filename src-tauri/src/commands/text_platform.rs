use super::*;

/// Enter after a dictation's paste, through the same key path as the "send"
/// voice command; see `insertion::send` for when it may go.
pub(crate) fn press_enter_after_paste(
    app: &tauri::AppHandle,
    outcome: PasteOutcome,
    send_request: &send::SendRequest,
    in_take_app: bool,
    before: &crate::insertion::voice_keys::BeforePaste,
    current: &dyn Fn() -> Result<(), String>,
    start_app: &dyn Fn() -> bool,
) -> Option<Result<(), send::SendSkipped>> {
    use crate::insertion::{menu_tracking, voice_keys};
    let watching = || app.state::<crate::AppState>().trigger_engine.is_running();
    // Only the menu probe before the key: a probe after it could not tell
    // whether Enter already went.
    let mut press_enter = |ready: &dyn Fn() -> Result<(), String>| {
        if keytrigger::backend::secure_input_enabled() || !menu_tracking::paste_ready(Some(app)) {
            return Err("Enter can't be pressed now".to_string());
        }
        // `perform` calls this after its own waits, right before the key.
        let key_ready = || {
            ready()?;
            if keytrigger::backend::secure_input_enabled() {
                return Err("Secure Input is on".to_string());
            }
            Ok(())
        };
        voice_keys::perform(crate::writing::VoiceCommand::Send, watching(), &key_ready)
            .map_err(|_| "Enter was not pressed".to_string())
    };
    let wants_enter = matches!(send_request, send::SendRequest::Enter { .. });
    let required_domain = match send_request {
        send::SendRequest::Enter { matched_domain, .. } => matched_domain.as_deref(),
        _ => None,
    };
    let site_matches = |domain: &str| crate::insertion::site_guard::live_matches_blocking(domain);
    send::after_paste(
        outcome,
        wants_enter,
        in_take_app,
        before,
        required_domain,
        send::Keys {
            current,
            start_app,
            wait: &mut thread::sleep,
            observe: &voice_keys::before_paste,
            watching: &watching,
            site_matches: &site_matches,
            press_enter: &mut press_enter,
        },
    )
}

pub(crate) fn try_paste_with_applescript(
    current: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    current()?;
    // Use AppleScript on macOS
    #[cfg(target_os = "macos")]
    {
        log::debug!("Using AppleScript for keyboard simulation");

        // AppleScript to simulate Cmd+V
        let script = r#"
            tell application "System Events"
                keystroke "v" using {command down}
            end tell
        "#;

        match std::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .output()
        {
            Ok(output) => {
                if output.status.success() {
                    // AppleScript paste successful
                    Ok(())
                } else {
                    let error = String::from_utf8_lossy(&output.stderr);
                    log::error!("AppleScript paste failed: {}", error);
                    Err(format!("AppleScript failed: {}", error))
                }
            }
            Err(e) => {
                log::error!("Failed to run AppleScript: {}", e);
                Err(format!("Failed to run AppleScript: {}", e))
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        // Keep Enigo as fallback for Linux due to X11/Wayland differences
        log::debug!("Using Enigo fallback for Linux keyboard simulation");

        let mut enigo = Enigo::new(&Settings::default())
            .map_err(|e| format!("Failed to initialize Enigo: {:?}", e))?;

        // Simulate Ctrl+V on Linux
        enigo
            .key(Key::Control, Press)
            .map_err(|e| format!("Failed to press Control: {:?}", e))?;
        thread::sleep(Duration::from_millis(20));
        if let Err(error) = current() {
            let _ = enigo.key(Key::Control, Release);
            return Err(error);
        }
        enigo
            .key(Key::Unicode('v'), Click)
            .map_err(|e| format!("Failed to click V: {:?}", e))?;
        thread::sleep(Duration::from_millis(20));
        enigo
            .key(Key::Control, Release)
            .map_err(|e| format!("Failed to release Control: {:?}", e))?;

        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        // Windows has no fallback: paste_windows' batched SendInput is the only path.
        log::debug!("No fallback for Windows - SendInput paste should have worked");
        Err("Windows paste failed (SendInput, no fallback)".to_string())
    }
}

/// The native paste, then the AppleScript fallback only if the native backend
/// itself failed. A refusal from `current` or `at_key` (cancel, hold, Secure
/// Input, lost clipboard) is final: a second backend would ask again and could
/// paste a take already reported as held. The backends are passed in so this
/// order is testable without posting a key. `posted` runs when either reports
/// success.
pub(crate) fn paste_with_fallback(
    current: &dyn Fn() -> Result<(), String>,
    at_key: &dyn Fn() -> Result<(), String>,
    native: impl FnOnce(
        &dyn Fn() -> Result<(), String>,
        &dyn Fn() -> Result<(), String>,
    ) -> Result<PasteOutcome, String>,
    fallback: impl FnOnce(&dyn Fn() -> Result<(), String>) -> Result<(), String>,
    posted: &dyn Fn(),
) -> PasteOutcome {
    let refused = std::cell::Cell::new(false);
    let latch = |check: &dyn Fn() -> Result<(), String>| check().inspect_err(|_| refused.set(true));
    let error = match native(&|| latch(current), &|| latch(at_key)) {
        Ok(outcome) => {
            posted();
            return outcome;
        }
        Err(error) if refused.get() => {
            log::info!("Paste skipped by guard: {}", error);
            return PasteOutcome::LeftInClipboard;
        }
        Err(error) => error,
    };
    log::warn!("rdev paste failed: {}, trying AppleScript fallback", error);

    // A failed or panicking fallback leaves the text on the clipboard for a
    // manual paste; neither fails the take.
    match panic::catch_unwind(AssertUnwindSafe(|| fallback(at_key))) {
        Ok(Ok(())) => {
            posted();
            log::info!("Paste shortcut posted with AppleScript");
            PasteOutcome::Pasted
        }
        Ok(Err(e)) => {
            log::warn!("AppleScript paste failed: {}, text remains in clipboard", e);
            PasteOutcome::LeftInClipboard
        }
        Err(panic_err) => {
            log::error!(
                "PANIC during paste: {:?}, text remains in clipboard",
                panic_err
            );
            PasteOutcome::LeftInClipboard
        }
    }
}

/// Judge a macOS take after its paste attempt: the result to report, and
/// whether the user's clipboard comes back now (`abandon`) instead of through
/// `finish`. An unpasted take reads as "Copied" only while the clipboard still
/// holds it. Once the key may have gone, an unpasted take that lost the
/// clipboard is an error, which the caller reports as an uncertain paste, and
/// the clipboard is not restored at once.
#[cfg(any(target_os = "macos", test))]
pub(super) fn settle_take(
    result: Result<Result<PasteOutcome, HeldReason>, String>,
    may_have_posted: bool,
    owned: impl FnOnce() -> bool,
) -> (Result<Result<PasteOutcome, HeldReason>, String>, bool) {
    let result = match result {
        Ok(Ok(outcome)) if outcome != PasteOutcome::Pasted && !owned() => Err(if may_have_posted {
            "Clipboard changed after paste".to_string()
        } else {
            "Clipboard changed before paste".to_string()
        }),
        other => other,
    };
    let restore_now = match &result {
        Ok(Ok(_)) => false,
        Ok(Err(_)) => true,
        Err(_) => !may_have_posted,
    };
    (result, restore_now)
}

// Helper function to send events with proper timing (Linux paste only)
#[cfg(target_os = "linux")]
fn send_key_event(event_type: &EventType) -> Result<(), SimulateError> {
    match simulate(event_type) {
        Ok(()) => {
            // Let the OS catch up - critical for proper key recognition
            thread::sleep(Duration::from_millis(50));
            Ok(())
        }
        Err(e) => {
            log::error!("Failed to send event {:?}: {:?}", event_type, e);
            Err(e)
        }
    }
}

// rdev implementation for more reliable paste
pub(super) fn try_paste_with_rdev(
    current: &dyn Fn() -> Result<(), String>,
    at_key: &dyn Fn() -> Result<(), String>,
) -> Result<PasteOutcome, String> {
    let paste_start = std::time::Instant::now();
    log::info!("=== PASTE CHAIN START ===");
    log::debug!("Platform: {}", std::env::consts::OS);
    log::debug!(
        "Method: rdev primary, fallback available: {}",
        cfg!(any(target_os = "macos", target_os = "linux"))
    );

    // Pre-paste delay; 0 on macOS (skip entirely), conservative on Windows/Linux.
    if !RDEV_PRE_PASTE_DELAY.is_zero() {
        thread::sleep(RDEV_PRE_PASTE_DELAY);
    }

    current()?;
    let result = {
        #[cfg(target_os = "macos")]
        {
            paste_mac(at_key, None).map(|()| PasteOutcome::Pasted)
        }

        #[cfg(target_os = "windows")]
        {
            paste_windows(at_key, None)
        }

        #[cfg(target_os = "linux")]
        {
            paste_linux(at_key)
                .map(|()| PasteOutcome::Pasted)
                .map_err(|e| format!("Failed to paste on Linux: {:?}", e))
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            Err("Unsupported platform for rdev".to_string())
        }
    };

    let paste_duration = paste_start.elapsed();
    match &result {
        Ok(PasteOutcome::Pasted) => {
            log::info!(
                "=== PASTE SHORTCUT SENT in {}ms ===",
                paste_duration.as_millis()
            );
        }
        Ok(_) => log::warn!("Paste shortcut only partially posted"),
        Err(e) => {
            log::warn!(
                "=== PASTE FAILED in {}ms: {} ===",
                paste_duration.as_millis(),
                e
            );
        }
    }

    result
}

#[cfg(target_os = "macos")]
pub(crate) fn paste_mac(
    current: &dyn Fn() -> Result<(), String>,
    receipt: Option<&RetryPaste>,
) -> Result<(), String> {
    use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
    use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

    // Virtual keycode for 'V' (kVK_ANSI_V).
    const VK_V: u16 = 9;

    log::debug!("Starting macOS paste simulation (core-graphics ⌘V)");

    // Settle delay (kept from the previous implementation).
    thread::sleep(Duration::from_millis(15));

    // Build ⌘V deterministically: the Command flag is set ON the V key events
    // themselves, so the paste no longer depends on the OS tracking a separately
    // posted synthetic Cmd key-down (rdev's approach, which intermittently dropped
    // the modifier and pasted a bare "v").
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|_| "Failed to create CGEventSource".to_string())?;
    let cmd = CGEventFlags::CGEventFlagCommand;

    let key_down = CGEvent::new_keyboard_event(source.clone(), VK_V, true)
        .map_err(|_| "Failed to create Cmd+V key-down event".to_string())?;
    key_down.set_flags(cmd);
    let key_up = CGEvent::new_keyboard_event(source, VK_V, false)
        .map_err(|_| "Failed to create Cmd+V key-up event".to_string())?;
    key_up.set_flags(cmd);
    current()?;
    key_down.post(CGEventTapLocation::HID);
    if let Some(receipt) = receipt {
        receipt.posted();
    }

    thread::sleep(Duration::from_millis(15));

    key_up.post(CGEventTapLocation::HID);

    log::debug!("macOS paste simulation completed (core-graphics)");
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn paste_windows(
    current: &dyn Fn() -> Result<(), String>,
    receipt: Option<&RetryPaste>,
) -> Result<PasteOutcome, String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VIRTUAL_KEY, VK_CONTROL, VK_V,
    };

    log::debug!("Starting Windows paste simulation (batched SendInput Ctrl+V)");

    fn key(vk: VIRTUAL_KEY, up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    dwExtraInfo: keytrigger::INJECTED_SIGNATURE,
                },
            },
        }
    }

    // Ctrl down, V down, V up, Ctrl up injected as ONE atomic batch: a single
    // SendInput call is serialized by Win32 and never interleaved with other input,
    // so V is always processed with Ctrl held. Deterministic analogue of the macOS
    // core-graphics fix, replacing rdev's four separate injections (which could let V
    // land before the held Ctrl registered).
    let inputs = [
        key(VK_CONTROL, false),
        key(VK_V, false),
        key(VK_V, true),
        key(VK_CONTROL, true),
    ];
    let cb = std::mem::size_of::<INPUT>() as i32;

    stop_stages::mark(Mark::SendInputSettleStart);
    // Settle before injecting (matches prior Windows timing).
    thread::sleep(Duration::from_millis(50));

    // SAFETY: `inputs` is a valid, correctly-sized slice of INPUT for the call.
    current()?;
    let mut sent = unsafe { SendInput(&inputs, cb) } as usize;
    if sent == inputs.len() {
        stop_stages::mark(Mark::SendInput);
        log::debug!("Windows paste injected {} events", sent);
        return Ok(PasteOutcome::Pasted);
    }

    // SendInput reports the count actually inserted; 0 means fully blocked (e.g. another
    // thread's BlockInput / UIPI) so nothing happened and a retry is safe. A partial
    // inject (1..=3) is NOT retried, to avoid a double paste.
    if sent == 0 {
        if let Some(receipt) = receipt {
            receipt.rearm()?;
        }
        log::warn!("Windows paste blocked (0 events); retrying once");
        thread::sleep(Duration::from_millis(50));
        current()?;
        sent = unsafe { SendInput(&inputs, cb) } as usize;
        if sent == inputs.len() {
            stop_stages::mark(Mark::SendInput);
            return Ok(PasteOutcome::Pasted);
        }
    }
    if sent > 0 {
        let releases = if sent == 2 {
            &inputs[2..]
        } else {
            &inputs[3..]
        };
        unsafe { SendInput(releases, cb) };
    }
    if sent >= 2 {
        if let Some(receipt) = receipt {
            receipt.posted();
        } else {
            return Ok(PasteOutcome::LeftInClipboard);
        }
    }

    Err(format!(
        "SendInput injected {}/{} Ctrl+V events (input blocked?)",
        sent,
        inputs.len()
    ))
}

#[cfg(target_os = "linux")]
fn paste_linux(current: &dyn Fn() -> Result<(), String>) -> Result<(), String> {
    log::debug!("Starting Linux paste simulation with rdev");
    current()?;
    send_key_event(&EventType::KeyPress(RdevKey::ControlLeft)).map_err(|_| "Paste failed")?;
    let result = current().and_then(|()| {
        send_key_event(&EventType::KeyPress(RdevKey::KeyV)).map_err(|_| "Paste failed".into())
    });
    if result.is_ok() {
        let _ = send_key_event(&EventType::KeyRelease(RdevKey::KeyV));
    }
    let _ = send_key_event(&EventType::KeyRelease(RdevKey::ControlLeft));
    result?;
    log::debug!("Linux paste simulation completed");
    Ok(())
}

#[cfg(test)]
#[path = "text_platform_tests.rs"]
mod tests;
