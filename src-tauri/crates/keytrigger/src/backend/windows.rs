//! Windows backend: a low-level keyboard hook (`WH_KEYBOARD_LL`) installed and
//! pumped on ONE dedicated thread (LL hook callbacks are delivered to the
//! installing thread's message loop, so install + `GetMessageW` must share a
//! thread).
//!
//! - Force the message queue with `PeekMessageW(PM_NOREMOVE)` and record the
//!   thread id before signalling ready, so `request_stop`'s `PostThreadMessageW`
//!   is never dropped.
//! - The C hook callback cannot capture Rust state, so per-thread state (the
//!   event `Sender` and the down-key set for repeat detection) lives in a
//!   `thread_local` set on the pump thread.
//! - Keys are tracked under their side's virtual key (`vk::tracked_vk`), so a
//!   generic `VK_CONTROL`/`VK_MENU`/`VK_SHIFT` event never merges left and
//!   right.
//! - A key-up can be lost (lock screen, UAC, secure desktop). When a key-down
//!   arrives for a key the hook still has as down, it asks `GetAsyncKeyState`
//!   about that one key; if the OS definitely had it up, the hook reports the
//!   missed key-up and treats the press as fresh (`vk::classify_key_down`).
//!   `GetAsyncKeyState` reads "up" for every key while this process can't open
//!   the input desktop; that state is unknown and never invents a key-up. A
//!   lost key-up of a key whose press the hook swallowed is not checked (the
//!   OS never saw it down), so the first later press counts as a repeat.
//! - When input leaves the user's desktop (lock, secure desktop, sleep) the
//!   hook reports the gap (`Control::ReEnable`): the host ends what was held
//!   without taking it for a key-up. Windows can drop the hook across that
//!   stretch without telling us, so when input comes back (or the machine
//!   wakes) the pump ends itself with `Control::Reinstall` and the host
//!   restarts it through the same path as a dead pump, outside its crash
//!   budget (`session::SessionWatch` decides when).
//! - There is NO timeout-disabled notification on Windows (unlike macOS);
//!   keep the callback tiny to stay under `LowLevelHooksTimeout`. If the pump
//!   itself ends, `run` returns, the engine reports the source as exited, and
//!   the host restarts it once.
//!
//! NOTE: cfg(windows)-only; verified by CI compilation + manual smoke (this repo
//! cannot run Windows runtime tests on macOS).

use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use arc_swap::ArcSwap;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel,
    TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
};
use windows::Win32::System::Power::{
    RegisterSuspendResumeNotification, UnregisterSuspendResumeNotification,
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
    DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, DESKTOP_HOOKCONTROL, DESKTOP_JOURNALRECORD,
    DESKTOP_READOBJECTS, HDESK, UOI_NAME,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, PeekMessageW,
    PostQuitMessage, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
    DEVICE_NOTIFY_CALLBACK, EVENT_SYSTEM_DESKTOPSWITCH, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
    MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND, PM_NOREMOVE, WH_KEYBOARD_LL,
    WINEVENT_OUTOFCONTEXT, WM_APP, WM_KEYDOWN, WM_QUIT, WM_SYSKEYDOWN,
};

use super::session::{SessionAction, SessionSignal, SessionWatch};
use super::vk::{
    classify_key_down, map_modifier_vk, should_consume_keydown, tracked_vk, zero_key_state,
    KeyBits, KeyDown, OsKey, ReadConditions,
};
use crate::engine::{ConsumeSet, Control, KeyEventSource, Msg, ReadySignal};
use crate::types::{KeySpec, ModSet, Modifier, NamedKey, RawKeyEvent, Side};

struct HookState {
    tx: Sender<Msg>,
    /// Currently-down virtual-key codes, for autorepeat detection (LL hooks do
    /// not flag repeats).
    down: KeyBits,
    /// Down keys whose press the hook swallowed: the OS never recorded them
    /// as down, so their state is not checked until a repeat passes through.
    swallowed: KeyBits,
    /// Lock-free consume set shared with the matcher's binding set; the hook
    /// consults it (no lock) to decide whether to swallow a key-down.
    consume: Arc<ArcSwap<ConsumeSet>>,
    /// Whether input is away from the user's desktop.
    session: SessionWatch,
}

/// Posted to the pump thread by the power callback, which runs elsewhere.
const WM_SESSION_SUSPEND: u32 = WM_APP + 1;
const WM_SESSION_RESUME: u32 = WM_APP + 2;

thread_local! {
    static HOOK_STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
    /// The name of the desktop the pump thread (and so its hook) belongs to.
    static HOOK_DESKTOP: Cell<Option<DesktopName>> = const { Cell::new(None) };
    /// This process's integrity level.
    static OWN_INTEGRITY: Cell<Option<u32>> = const { Cell::new(None) };
}

/// A desktop's name, NUL-padded. Names are unique within a window station, so
/// equal names are the same desktop.
type DesktopName = [u16; 256];

pub struct WinKeyboardHook {
    /// Pump-thread id, set once the queue exists; 0 until ready / after stop.
    thread_id: AtomicU32,
    /// Sticky stop request, for a stop that arrives before `thread_id` is set.
    stop_requested: AtomicBool,
}

impl WinKeyboardHook {
    pub fn new() -> Self {
        Self {
            thread_id: AtomicU32::new(0),
            stop_requested: AtomicBool::new(false),
        }
    }
}

impl KeyEventSource for WinKeyboardHook {
    fn run(&self, tx: Sender<Msg>, ready: ReadySignal, consume: Arc<ArcSwap<ConsumeSet>>) {
        let consume_for_hook = Arc::clone(&consume);
        HOOK_STATE.with(|s| {
            *s.borrow_mut() = Some(HookState {
                tx: tx.clone(),
                down: KeyBits::default(),
                swallowed: KeyBits::default(),
                consume: consume_for_hook,
                session: SessionWatch::default(),
            });
        });
        let own_desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) }
            .ok()
            .and_then(desktop_name);
        HOOK_DESKTOP.with(|d| d.set(own_desktop));
        OWN_INTEGRITY.with(|i| i.set(integrity(unsafe { GetCurrentProcess() })));

        // Force the thread message queue to exist before anyone posts to it.
        let mut msg = MSG::default();
        unsafe {
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        }
        self.thread_id
            .store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
        if self.stop_requested.load(Ordering::SeqCst) {
            self.thread_id.store(0, Ordering::SeqCst);
            HOOK_STATE.with(|s| *s.borrow_mut() = None);
            ready.err("stopped before the hook was installed");
            return;
        }

        let hook =
            match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), None, 0) } {
                Ok(hook) => hook,
                Err(e) => {
                    log::error!("keytrigger: SetWindowsHookExW failed: {e}");
                    self.thread_id.store(0, Ordering::SeqCst);
                    HOOK_STATE.with(|s| *s.borrow_mut() = None);
                    ready.err(format!("SetWindowsHookExW failed: {e}"));
                    return;
                }
            };

        // Desktop switches (lock, unlock, UAC, Ctrl+Alt+Del) arrive on this
        // thread's message loop; sleep and wake are posted to it.
        let desktop_hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_DESKTOPSWITCH,
                EVENT_SYSTEM_DESKTOPSWITCH,
                None,
                Some(desktop_switched),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if desktop_hook.0.is_null() {
            log::warn!("keytrigger: desktop switches will not be seen");
        }
        let mut power_params = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(power_changed),
            Context: self.thread_id.load(Ordering::SeqCst) as usize as *mut core::ffi::c_void,
        };
        let power = unsafe {
            RegisterSuspendResumeNotification(
                HANDLE(&mut power_params as *mut _ as *mut core::ffi::c_void),
                DEVICE_NOTIFY_CALLBACK,
            )
        };
        if power.is_err() {
            log::warn!("keytrigger: sleep and wake will not be seen");
        }

        ready.ok();

        // Pump until WM_QUIT (posted by request_stop, or by a reinstall). The
        // LL hook and the desktop-switch hook fire as a side effect of message
        // processing on this thread.
        loop {
            let result = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if result.0 <= 0 {
                if result.0 < 0 {
                    log::warn!("keytrigger: hook message pump failed");
                }
                break; // 0 = WM_QUIT, -1 = error
            }
            match msg.message {
                WM_SESSION_SUSPEND => on_session(SessionSignal::Suspending),
                WM_SESSION_RESUME => on_session(SessionSignal::Resumed {
                    ours: input_desktop_is_ours(),
                }),
                _ => {}
            }
        }

        unsafe {
            if let Ok(power) = power {
                let _ = UnregisterSuspendResumeNotification(power);
            }
            if !desktop_hook.0.is_null() {
                let _ = UnhookWinEvent(desktop_hook);
            }
            let _ = UnhookWindowsHookEx(hook);
        }
        self.thread_id.store(0, Ordering::SeqCst);
        HOOK_STATE.with(|s| *s.borrow_mut() = None);
        HOOK_DESKTOP.with(|d| d.set(None));
    }

    fn request_stop(&self) {
        self.stop_requested.store(true, Ordering::SeqCst);
        let id = self.thread_id.load(Ordering::SeqCst);
        if id != 0 {
            let posted = unsafe { PostThreadMessageW(id, WM_QUIT, WPARAM(0), LPARAM(0)) };
            if posted.is_err() {
                // The engine's join is bounded; it gives up on this thread.
                log::warn!("keytrigger: could not post the hook pump's quit message");
            }
        }
    }
}

fn desktop_name(desktop: HDESK) -> Option<DesktopName> {
    let mut name: DesktopName = [0; 256];
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            std::mem::size_of_val(&name) as u32,
            None,
        )
    }
    .ok()?;
    Some(name)
}

/// Whether input is on the hook's own desktop. False on the lock screen, a
/// secure desktop, or any other desktop (even one this process can open):
/// there the hook sees no keys and `GetAsyncKeyState` reads every key as up.
fn input_desktop_is_ours() -> bool {
    input_desktop_is_ours_with(DESKTOP_READOBJECTS)
}

/// [`input_desktop_is_ours`], and this process may hook and journal on it:
/// `GetAsyncKeyState` also reads zero when the input desktop denies either.
fn key_state_is_readable() -> bool {
    input_desktop_is_ours_with(DESKTOP_ACCESS_FLAGS(
        DESKTOP_READOBJECTS.0 | DESKTOP_HOOKCONTROL.0 | DESKTOP_JOURNALRECORD.0,
    ))
}

fn input_desktop_is_ours_with(access: DESKTOP_ACCESS_FLAGS) -> bool {
    let Some(own) = HOOK_DESKTOP.with(Cell::get) else {
        return false;
    };
    match unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, access) } {
        Ok(input) => {
            let name = desktop_name(input);
            let _ = unsafe { CloseDesktop(input) };
            name == Some(own)
        }
        Err(_) => false,
    }
}

/// The OS's state of `vk` before the event being processed. A zero read is
/// re-read between two samples of the conditions that make it trustworthy,
/// and is a definite "up" only if both samples vouch for it; otherwise it is
/// unknown, which keeps the press a repeat.
fn os_key(vk: u32) -> OsKey {
    if unsafe { GetAsyncKeyState(vk as i32) } < 0 {
        return OsKey::Down;
    }
    let before = read_conditions();
    if unsafe { GetAsyncKeyState(vk as i32) } < 0 {
        return OsKey::Down;
    }
    zero_key_state(before, read_conditions(), OWN_INTEGRITY.with(Cell::get))
}

fn read_conditions() -> ReadConditions {
    ReadConditions {
        readable_desktop: key_state_is_readable(),
        foreground: foreground_integrity(),
    }
}

/// The foreground window, and the integrity level of the process that owns it.
fn foreground_integrity() -> Option<(usize, u32)> {
    let window = unsafe { GetForegroundWindow() };
    if window.is_invalid() {
        return None;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    let level = if pid == unsafe { GetCurrentProcessId() } {
        OWN_INTEGRITY.with(Cell::get)
    } else {
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let level = integrity(process);
        let _ = unsafe { CloseHandle(process) };
        level
    };
    level.map(|level| (window.0 as usize, level))
}

/// The mandatory integrity level (RID) of `process`'s token.
fn integrity(process: HANDLE) -> Option<u32> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    let mut buffer = [0u64; 16];
    let mut needed = 0;
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast()),
            std::mem::size_of_val(&buffer) as u32,
            &mut needed,
        )
    };
    let level = read.ok().and_then(|()| {
        let label = unsafe { &*(buffer.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
        let sid = label.Label.Sid;
        let count = unsafe { *GetSidSubAuthorityCount(sid) };
        (count > 0).then(|| unsafe { *GetSidSubAuthority(sid, u32::from(count) - 1) })
    });
    let _ = unsafe { CloseHandle(token) };
    level
}

/// Act on a session signal, on the pump thread.
fn on_session(signal: SessionSignal) {
    HOOK_STATE.with(|s| {
        let Ok(mut state) = s.try_borrow_mut() else {
            return;
        };
        let Some(state) = state.as_mut() else {
            return;
        };
        match state.session.on(signal) {
            SessionAction::Nothing => {}
            SessionAction::KeyUpsLost => {
                let _ = state.tx.send(Msg::Control(Control::ReEnable));
            }
            SessionAction::Reinstall => {
                log::info!("keytrigger: input is back; reinstalling the keyboard hook");
                let _ = state.tx.send(Msg::Control(Control::Reinstall));
                unsafe { PostQuitMessage(0) };
            }
        }
    });
}

unsafe extern "system" fn desktop_switched(
    _hook: HWINEVENTHOOK,
    event: u32,
    _hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    if event == EVENT_SYSTEM_DESKTOPSWITCH {
        let _ = std::panic::catch_unwind(|| {
            on_session(SessionSignal::DesktopSwitched {
                ours: input_desktop_is_ours(),
            })
        });
    }
}

/// Runs on a system thread: forwards sleep and wake to the pump thread whose
/// id is `context`.
unsafe extern "system" fn power_changed(
    context: *const core::ffi::c_void,
    kind: u32,
    _setting: *const core::ffi::c_void,
) -> u32 {
    let message = match kind {
        PBT_APMSUSPEND => WM_SESSION_SUSPEND,
        PBT_APMRESUMEAUTOMATIC => WM_SESSION_RESUME,
        _ => return 0,
    };
    let _ = unsafe { PostThreadMessageW(context as usize as u32, message, WPARAM(0), LPARAM(0)) };
    0
}

/// Whether a hook event is one of Voicetypr's OWN synthetic keystrokes: injected
/// (`LLKHF_INJECTED`) AND carrying our [`crate::INJECTED_SIGNATURE`] in `dwExtraInfo`.
/// External tools' injected input (Stream Deck, AutoHotkey, PowerToys) sets the
/// injected flag but NOT our signature, so it returns false and is allowed through.
#[inline]
fn is_own_injection(flags: u32, extra_info: usize) -> bool {
    (flags & LLKHF_INJECTED.0) != 0 && extra_info == crate::INJECTED_SIGNATURE
}

unsafe extern "system" fn keyboard_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // A panic unwinding out of an `extern "system"` (Win32) callback is UB
        // and aborts the whole process across the FFI boundary, so catch it and
        // fall through to the trailing CallNextHookEx. The closure returns whether
        // the key was consumed; a panic is treated as "not consumed" (pass through).
        let consumed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
            // Ignore only Voicetypr's OWN synthetic keystrokes. The post-transcription
            // paste (commands::text::paste_windows) injects Ctrl+V via SendInput stamped
            // with crate::INJECTED_SIGNATURE in dwExtraInfo; forwarding it to the matcher
            // could re-trigger a ModifierHold on Ctrl (the paste modifier), spuriously
            // satisfy a DoubleTap/Chord, or wedge state if a synthetic key-up is missed. A
            // WH_KEYBOARD_LL hook cannot see the injecting pid, so we distinguish by
            // dwExtraInfo rather than a blanket LLKHF_INJECTED drop — that blanket drop
            // regressed external tools (Stream Deck, AutoHotkey, PowerToys) that fire the
            // hotkey via SendInput (which sets LLKHF_INJECTED). Their events carry a
            // different dwExtraInfo and pass through. Still chain CallNextHookEx below.
            if is_own_injection(kb.flags.0, kb.dwExtraInfo) {
                return false;
            }
            let message = wparam.0 as u32;
            let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
            let vk = kb.vkCode;
            let tracked = tracked_vk(vk, kb.scanCode, kb.flags.0);
            HOOK_STATE.with(|s| {
                if let Some(state) = s.borrow_mut().as_mut() {
                    let (key, side) = map_vk(vk, kb.scanCode, kb.flags.0);
                    let is_repeat = if down {
                        let held = state.down.contains(tracked);
                        let swallowed = state.swallowed.contains(tracked);
                        match classify_key_down(held, swallowed, || os_key(tracked)) {
                            KeyDown::Fresh => {
                                state.down.insert(tracked);
                                false
                            }
                            KeyDown::Repeat => {
                                // Repeats are never swallowed: from here the
                                // OS tracks this key too.
                                state.swallowed.remove(tracked);
                                true
                            }
                            KeyDown::MissedUp => {
                                let _ = state.tx.send(Msg::Raw(RawKeyEvent {
                                    key,
                                    side,
                                    down: false,
                                    is_repeat: false,
                                }));
                                false
                            }
                        }
                    } else {
                        state.down.remove(tracked);
                        state.swallowed.remove(tracked);
                        false
                    };
                    let _ = state.tx.send(Msg::Raw(RawKeyEvent {
                        key,
                        side,
                        down,
                        is_repeat,
                    }));
                    // Forward EVERY event to the matcher for observation, but
                    // swallow (consume) only a non-repeat, non-modifier key-down
                    // whose exact (mods, key) is a registered combo/single. A bare
                    // modifier VK is NEVER consumed — swallowing Control/Shift/Alt/
                    // Win would globally break shortcuts like Ctrl+C/V. macOS routes
                    // modifier changes through a FlagsChanged branch that always
                    // passes through; `should_consume_keydown` enforces the same
                    // invariant here (pure + unit-tested in `backend::vk`).
                    let consumed = should_consume_keydown(
                        vk,
                        key,
                        side,
                        down,
                        is_repeat,
                        modset_from_down(&state.down),
                        &state.consume.load(),
                    );
                    if down && side.is_none() && !consumed {
                        crate::note_text_key_down();
                    }
                    if consumed {
                        state.swallowed.insert(tracked);
                        let _ = state
                            .tx
                            .send(Msg::Control(crate::engine::Control::ChordMatched));
                    }
                    consumed
                } else {
                    false
                }
            })
        }))
        .unwrap_or(false);
        if consumed {
            // Swallow: do not chain to the next hook, so the key never reaches
            // the focused application.
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Whether any virtual key, on either side and with or without the extended
/// flag, maps to `key`.
pub(super) fn can_fire(key: KeySpec) -> bool {
    (0..=0xFF).any(|vk| {
        [(0, 0), (0x36, 0), (0, 0x01), (0x36, 0x01)]
            .into_iter()
            .any(|(scan_code, flags)| map_vk(vk, scan_code, flags).0 == key)
    })
}

/// Map a Windows virtual-key code to a [`KeySpec`] and (for side modifiers) a
/// [`Side`]. Unmapped keys fall back to [`KeySpec::Raw`].
fn map_vk(vk: u32, scan_code: u32, flags: u32) -> (KeySpec, Option<Side>) {
    // Side-specific modifiers (LL hook reports L/R distinctly).
    if let Some(mapped) = map_modifier_vk(vk, scan_code, flags) {
        return mapped;
    }
    match vk {
        0x5B => return (KeySpec::Named(NamedKey::MetaLeft), Some(Side::Left)),
        0x5C => return (KeySpec::Named(NamedKey::MetaRight), Some(Side::Right)),
        _ => {}
    }

    // Letters: VK 'A'..'Z' == ASCII 0x41..0x5A.
    if (0x41..=0x5A).contains(&vk) {
        let letter = [
            NamedKey::A,
            NamedKey::B,
            NamedKey::C,
            NamedKey::D,
            NamedKey::E,
            NamedKey::F,
            NamedKey::G,
            NamedKey::H,
            NamedKey::I,
            NamedKey::J,
            NamedKey::K,
            NamedKey::L,
            NamedKey::M,
            NamedKey::N,
            NamedKey::O,
            NamedKey::P,
            NamedKey::Q,
            NamedKey::R,
            NamedKey::S,
            NamedKey::T,
            NamedKey::U,
            NamedKey::V,
            NamedKey::W,
            NamedKey::X,
            NamedKey::Y,
            NamedKey::Z,
        ][(vk - 0x41) as usize];
        return (KeySpec::Named(letter), None);
    }
    // Top-row digits: VK '0'..'9' == 0x30..0x39.
    if (0x30..=0x39).contains(&vk) {
        let digit = [
            NamedKey::Digit0,
            NamedKey::Digit1,
            NamedKey::Digit2,
            NamedKey::Digit3,
            NamedKey::Digit4,
            NamedKey::Digit5,
            NamedKey::Digit6,
            NamedKey::Digit7,
            NamedKey::Digit8,
            NamedKey::Digit9,
        ][(vk - 0x30) as usize];
        return (KeySpec::Named(digit), None);
    }
    // Function keys: VK_F1 (0x70) .. VK_F24 (0x87).
    if (0x70..=0x87).contains(&vk) {
        let f = [
            NamedKey::F1,
            NamedKey::F2,
            NamedKey::F3,
            NamedKey::F4,
            NamedKey::F5,
            NamedKey::F6,
            NamedKey::F7,
            NamedKey::F8,
            NamedKey::F9,
            NamedKey::F10,
            NamedKey::F11,
            NamedKey::F12,
            NamedKey::F13,
            NamedKey::F14,
            NamedKey::F15,
            NamedKey::F16,
            NamedKey::F17,
            NamedKey::F18,
            NamedKey::F19,
            NamedKey::F20,
            NamedKey::F21,
            NamedKey::F22,
            NamedKey::F23,
            NamedKey::F24,
        ][(vk - 0x70) as usize];
        return (KeySpec::Named(f), None);
    }
    // Numpad: VK_NUMPAD0 (0x60) .. VK_NUMPAD9 (0x69).
    if (0x60..=0x69).contains(&vk) {
        let n = [
            NamedKey::Numpad0,
            NamedKey::Numpad1,
            NamedKey::Numpad2,
            NamedKey::Numpad3,
            NamedKey::Numpad4,
            NamedKey::Numpad5,
            NamedKey::Numpad6,
            NamedKey::Numpad7,
            NamedKey::Numpad8,
            NamedKey::Numpad9,
        ][(vk - 0x60) as usize];
        return (KeySpec::Named(n), None);
    }

    let named = match vk {
        0x20 => Some(NamedKey::Space),
        0x0D => Some(NamedKey::Enter),
        0x1B => Some(NamedKey::Escape),
        0x09 => Some(NamedKey::Tab),
        0x08 => Some(NamedKey::Backspace),
        0x2E => Some(NamedKey::Delete),
        0x2D => Some(NamedKey::Insert),
        0x24 => Some(NamedKey::Home),
        0x23 => Some(NamedKey::End),
        0x21 => Some(NamedKey::PageUp),
        0x22 => Some(NamedKey::PageDown),
        0x25 => Some(NamedKey::ArrowLeft),
        0x26 => Some(NamedKey::ArrowUp),
        0x27 => Some(NamedKey::ArrowRight),
        0x28 => Some(NamedKey::ArrowDown),
        0x14 => Some(NamedKey::CapsLock),
        0x6A => Some(NamedKey::NumpadMultiply),
        0x6B => Some(NamedKey::NumpadAdd),
        0x6D => Some(NamedKey::NumpadSubtract),
        0x6E => Some(NamedKey::NumpadDecimal),
        0x6F => Some(NamedKey::NumpadDivide),
        0x92 => Some(NamedKey::NumpadEqual), // VK_OEM_NEC_EQUAL ('=' on numpad)
        // Punctuation / OEM keys (US ANSI layout).
        0xBA => Some(NamedKey::Semicolon),
        0xBB => Some(NamedKey::Equal),
        0xBC => Some(NamedKey::Comma),
        0xBD => Some(NamedKey::Minus),
        0xBE => Some(NamedKey::Period),
        0xBF => Some(NamedKey::Slash),
        0xC0 => Some(NamedKey::Backquote),
        0xDB => Some(NamedKey::BracketLeft),
        0xDC => Some(NamedKey::Backslash),
        0xDD => Some(NamedKey::BracketRight),
        0xDE => Some(NamedKey::Quote),
        _ => None,
    };

    match named {
        Some(n) => (KeySpec::Named(n), None),
        None => (KeySpec::Raw(vk), None),
    }
}

/// Derive the side-agnostic [`ModSet`] currently held from the down keys.
fn modset_from_down(down: &KeyBits) -> ModSet {
    let held = |vks: &[u32]| vks.iter().any(|vk| down.contains(*vk));
    let mut m = ModSet::empty();
    if held(&[0x10, 0xA0, 0xA1]) {
        m.insert(Modifier::Shift);
    }
    if held(&[0x11, 0xA2, 0xA3]) {
        m.insert(Modifier::Control);
    }
    if held(&[0x12, 0xA4, 0xA5]) {
        m.insert(Modifier::Alt);
    }
    if held(&[0x5B, 0x5C]) {
        m.insert(Modifier::Meta);
    }
    m
}

#[cfg(test)]
mod injection_filter_tests {
    use super::*;

    #[test]
    fn own_injection_is_ignored() {
        // Injected flag + our signature => our own paste => ignored.
        assert!(is_own_injection(
            LLKHF_INJECTED.0,
            crate::INJECTED_SIGNATURE
        ));
    }

    #[test]
    fn external_injection_passes_through() {
        // Injected flag but NOT our signature (Stream Deck / AutoHotkey) => allowed.
        assert!(!is_own_injection(LLKHF_INJECTED.0, 0));
        assert!(!is_own_injection(LLKHF_INJECTED.0, 0xDEAD_BEEF));
    }

    #[test]
    fn physical_key_passes_through() {
        // No injected flag => physical key => allowed regardless of extra_info.
        assert!(!is_own_injection(0, 0));
        assert!(!is_own_injection(0, crate::INJECTED_SIGNATURE));
    }
}

#[cfg(test)]
mod can_fire_tests {
    use super::can_fire;
    use crate::types::{KeySpec, NamedKey};

    #[test]
    fn the_numpad_enter_never_fires_and_f21_to_f24_do() {
        assert!(!can_fire(KeySpec::Named(NamedKey::NumpadEnter)));
        for key in [
            NamedKey::F21,
            NamedKey::F22,
            NamedKey::F23,
            NamedKey::F24,
            NamedKey::Enter,
            NamedKey::Space,
        ] {
            assert!(can_fire(KeySpec::Named(key)), "{key:?}");
        }
    }
}
