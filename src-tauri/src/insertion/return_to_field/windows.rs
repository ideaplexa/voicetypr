//! The captured field through UI Automation. The element is kept across
//! threads, so the process keeps a multithreaded apartment alive for it.
//! A field is written straight where that is safe (`windows_write`), else a
//! return moves focus.
use super::{FieldNow, Via, Write};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoIncrementMTAUsage, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{CUIAutomation8, IUIAutomation2, IUIAutomationElement};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VK_MENU,
};
use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindow,
    SetForegroundWindow, GA_ROOT,
};

/// UIA's own IPC limit for each call to another app (a hung app).
const TIMEOUT_MS: u32 = 250;

struct Automation(IUIAutomation2);
// SAFETY: created in the MTA, which this process keeps alive for good; MTA
// objects may be called from any thread in it.
unsafe impl Send for Automation {}
// SAFETY: as above.
unsafe impl Sync for Automation {}

/// A focused element and the top-level window it was in.
pub(in crate::insertion) struct Element {
    element: IUIAutomationElement,
    window: isize,
    /// The element's and the window's process at capture; 0 when unreadable.
    process: i32,
    window_process: u32,
}
// SAFETY: as for Automation.
unsafe impl Send for Element {}
// SAFETY: as for Automation.
unsafe impl Sync for Element {}

struct Apartment;
impl Apartment {
    fn enter() -> Option<Self> {
        // SAFETY: paired with CoUninitialize in drop on this same thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()? };
        Some(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: paired with a successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

fn automation() -> Option<&'static IUIAutomation2> {
    static AUTOMATION: OnceLock<Option<Automation>> = OnceLock::new();
    AUTOMATION
        .get_or_init(|| {
            // SAFETY: the usage cookie is never released, so the MTA outlives
            // every element kept; the caller is inside an MTA apartment.
            unsafe {
                CoIncrementMTAUsage().ok()?;
                let automation: IUIAutomation2 =
                    CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
                automation.SetConnectionTimeout(TIMEOUT_MS).ok()?;
                automation.SetTransactionTimeout(TIMEOUT_MS).ok()?;
                Some(Automation(automation))
            }
        })
        .as_ref()
        .map(|automation| &automation.0)
}

/// Run UIA work inside the shared MTA apartment and bounded singleton.
pub(crate) fn with_automation<T>(work: impl FnOnce(&IUIAutomation2) -> Option<T>) -> Option<T> {
    let _apartment = Apartment::enter()?;
    let automation = automation()?;
    work(automation)
}

/// The focused element, and whether it is a password field (or its
/// protection cannot be read, which counts as one).
pub(in crate::insertion) fn focused() -> Option<(Element, bool)> {
    let _apartment = Apartment::enter()?;
    let automation = automation()?;
    // SAFETY: UIA calls inside an MTA apartment.
    unsafe {
        let element = automation.GetFocusedElement().ok()?;
        let secure = element
            .CurrentIsPassword()
            .map(|secure| secure.as_bool())
            .unwrap_or(true);
        let front = GetForegroundWindow();
        let mut window_process = 0u32;
        GetWindowThreadProcessId(front, Some(&mut window_process));
        let process = element.CurrentProcessId().unwrap_or(0);
        Some((
            Element {
                element,
                window: front.0 as isize,
                process,
                window_process,
            },
            secure,
        ))
    }
}

/// The field has UIA focus and its window is the one keys go to. UIA reports
/// focus inside a minimised or background window too, where a paste would not
/// land: P2 on a Windows runner (10 Dec) read back a SetFocus into a minimised
/// window, and only the check at the key kept the paste from going astray.
pub(in crate::insertion) fn is_focused(element: &Element) -> Option<bool> {
    let _apartment = Apartment::enter()?;
    let automation = automation()?;
    // SAFETY: UIA calls inside an MTA apartment; GetForegroundWindow only reads.
    unsafe {
        let focused = automation.GetFocusedElement().ok()?;
        let same = automation
            .CompareElements(&element.element, &focused)
            .ok()?
            .as_bool();
        Some(same && GetForegroundWindow().0 as isize == element.window)
    }
}

pub(super) fn observe_element(element: &Element) -> Option<super::ElementFocus> {
    let _apartment = Apartment::enter()?;
    let automation = automation()?;
    // SAFETY: UIA calls inside an MTA apartment; GetAncestor/GetForegroundWindow only read.
    unsafe {
        let focused = automation.GetFocusedElement().ok()?;
        let same = automation
            .CompareElements(&element.element, &focused)
            .ok()?
            .as_bool();
        if same {
            return Some(if GetForegroundWindow().0 as isize == element.window {
                super::ElementFocus::SameField
            } else {
                super::ElementFocus::DifferentWindow
            });
        }
        let focused_window = root_window_of(automation, &focused)?;
        Some(if focused_window == element.window {
            super::ElementFocus::OtherFieldInSameWindow
        } else {
            super::ElementFocus::DifferentWindow
        })
    }
}

unsafe fn root_window_of(
    automation: &IUIAutomation2,
    focused: &IUIAutomationElement,
) -> Option<isize> {
    let mut current = focused.clone();
    let walker = automation.ControlViewWalker().ok();
    for _ in 0..64 {
        if let Ok(hwnd) = current.CurrentNativeWindowHandle() {
            if !hwnd.0.is_null() {
                let root = GetAncestor(hwnd, GA_ROOT);
                let resolved = if !root.0.is_null() { root } else { hwnd };
                return Some(resolved.0 as isize);
            }
        }
        let walker = walker.as_ref()?;
        current = walker.GetParentElement(&current).ok()?;
    }
    None
}

pub(super) fn state(element: &Element) -> FieldNow {
    let Some(_apartment) = Apartment::enter() else {
        return FieldNow::Unknown;
    };
    // SAFETY: UIA call inside an MTA apartment; a closed element errors.
    if unsafe { element.element.CurrentProcessId() }.is_err() {
        return FieldNow::Gone;
    }
    // SAFETY: as above. Protection that cannot be read counts as a password field.
    if unsafe { element.element.CurrentIsPassword() }
        .map(|secure| secure.as_bool())
        .unwrap_or(true)
    {
        return FieldNow::Secure;
    }
    match is_focused(element) {
        Some(true) => FieldNow::Focused,
        Some(false) if on_current_desktop(element.window) == Some(true) => FieldNow::Elsewhere,
        Some(false) => FieldNow::OffSpace,
        None => FieldNow::Unknown,
    }
}

/// Whether the field's window is on the virtual desktop in front. A check
/// that fails (a closed window, COM, the call) answers None, and the take is
/// held: a desktop is never switched.
fn on_current_desktop(window: isize) -> Option<bool> {
    let window = HWND(window as *mut core::ffi::c_void);
    // SAFETY: IsWindow only reads whether the handle names a live window; the
    // caller is inside an MTA apartment for the COM calls.
    unsafe {
        if !IsWindow(Some(window)).as_bool() {
            return None;
        }
        let manager: IVirtualDesktopManager =
            CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_INPROC_SERVER).ok()?;
        Some(
            manager
                .IsWindowOnCurrentVirtualDesktop(window)
                .ok()?
                .as_bool(),
        )
    }
}

fn alt(up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_MENU,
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

/// Focus the field (R2: UIA SetFocus), else bring its window forward with an
/// Alt press around SetForegroundWindow and focus it again (R1b). Accepted
/// only when the focused element reads back as this one in the window in
/// front; an elevated app refuses both and the take is held. A minimised
/// window is held, never restored, and the Alt press is skipped once the user
/// has moved to another window meanwhile.
pub(super) fn focus(element: &Element) -> Option<Via> {
    let _apartment = Apartment::enter()?;
    let window = HWND(element.window as *mut core::ffi::c_void);
    // SAFETY: IsWindow and IsIconic only read the window's state.
    if !unsafe { IsWindow(Some(window)) }.as_bool() || unsafe { IsIconic(window) }.as_bool() {
        return None;
    }
    // SAFETY: GetForegroundWindow only reads.
    let front = unsafe { GetForegroundWindow() };
    // SAFETY: UIA call inside an MTA apartment.
    let _ = unsafe { element.element.SetFocus() };
    if read_back(element, 3) {
        return Some(Via::SetFocus);
    }
    // SAFETY: as above.
    let now = unsafe { GetForegroundWindow() };
    if now != front && now != window {
        return None;
    }
    let size = std::mem::size_of::<INPUT>() as i32;
    // SAFETY: valid INPUT values of the stated size; the window was checked.
    unsafe {
        SendInput(&[alt(false)], size);
        let _ = SetForegroundWindow(window);
        SendInput(&[alt(true)], size);
        let _ = element.element.SetFocus();
    }
    read_back(element, 10).then_some(Via::Alt)
}

fn read_back(element: &Element, tries: u32) -> bool {
    for _ in 0..tries {
        if is_focused(element) == Some(true) {
            return true;
        }
        thread::sleep(Duration::from_millis(30));
    }
    false
}

#[path = "../../command_mode/selection/windows.rs"]
pub(crate) mod command;
#[path = "windows_write.rs"]
mod straight;
#[path = "../swap_back/windows.rs"]
mod swap;
pub(super) use straight::write;
