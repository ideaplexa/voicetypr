//! Compiled inside return_to_field::windows to share the captured MTA element.
//! The straight write: the field's value set whole through ValuePattern, only
//! as [`splice::plan`] allows, and believed only when it reads back. Nothing
//! here moves focus, and no field text is kept or logged.
use super::super::splice::{self, Facts, Outcome};
use super::*;
use windows::core::BSTR;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::Accessibility::{
    IUIAutomationValuePattern, UIA_EditControlTypeId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW, GetWindowThreadProcessId, IsWindowUnicode, SendMessageTimeoutW, ES_MULTILINE,
    GWL_STYLE, SMTO_ABORTIFHUNG,
};

// Winuser.h values; the crate keeps them behind the unused Controls feature.
const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;

fn value_of(pattern: &IUIAutomationValuePattern) -> Option<Vec<u16>> {
    // SAFETY: a live pattern inside an MTA apartment.
    Some(unsafe { pattern.CurrentValue() }.ok()?.to_vec())
}

/// An edit window's message, bounded like every other call to another app.
fn send(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
    // SAFETY: the callers send system edit messages, whose pointers Windows
    // marshals across processes; a hung app is given up on.
    let sent = unsafe {
        SendMessageTimeoutW(
            window,
            message,
            wparam,
            lparam,
            SMTO_ABORTIFHUNG,
            TIMEOUT_MS,
            None,
        )
    };
    sent.0 != 0
}

/// The selection of a Win32 edit window, in UTF-16 units. An ANSI window
/// counts in bytes of its code page, so it answers None.
fn selection(window: HWND) -> Option<(usize, usize)> {
    // SAFETY: only reads the window's kind.
    if !unsafe { IsWindowUnicode(window) }.as_bool() {
        return None;
    }
    let (mut start, mut end) = (u32::MAX, u32::MAX);
    let sent = send(
        window,
        EM_GETSEL,
        WPARAM(&mut start as *mut u32 as usize),
        LPARAM(&mut end as *mut u32 as isize),
    );
    // Offsets left untouched are no selection: the plan refuses them.
    sent.then_some((start as usize, end as usize))
}

/// The field's edit window, when it has one.
fn edit_window(element: &Element) -> Option<HWND> {
    // SAFETY: UIA call inside an MTA apartment.
    let window = unsafe { element.element.CurrentNativeWindowHandle() }.ok()?;
    (!window.0.is_null()).then_some(window)
}

/// The captured element, still in the process and window it was captured in
/// (a window handle can be reused by another process).
fn same_field(automation: &IUIAutomation2, element: &Element) -> bool {
    let window = HWND(element.window as *mut core::ffi::c_void);
    let mut owner = 0u32;
    // SAFETY: IsWindow and GetWindowThreadProcessId only read; the UIA calls
    // are inside an MTA apartment.
    unsafe {
        if element.process == 0 || !IsWindow(Some(window)).as_bool() {
            return false;
        }
        GetWindowThreadProcessId(window, Some(&mut owner));
        owner == element.window_process
            && element
                .element
                .CurrentProcessId()
                .is_ok_and(|process| process == element.process)
            && root_window_of(automation, &element.element) == Some(element.window)
    }
}

/// Run `decide` on the field's facts as they are now.
fn with_facts<T>(
    automation: &IUIAutomation2,
    element: &Element,
    value: &IUIAutomationValuePattern,
    decide: impl FnOnce(&Facts<'_>) -> T,
) -> T {
    let field = &element.element;
    // SAFETY: UIA calls inside an MTA apartment. Each unreadable property
    // takes the value that refuses the write.
    unsafe {
        let framework = field
            .CurrentFrameworkId()
            .map(|text| text.to_string())
            .unwrap_or_default();
        let class = field
            .CurrentClassName()
            .map(|text| text.to_string())
            .unwrap_or_default();
        let multiline_window = field.CurrentNativeWindowHandle().map_or(true, |hwnd| {
            hwnd.0.is_null() || GetWindowLongW(hwnd, GWL_STYLE) & ES_MULTILINE != 0
        });
        decide(&Facts {
            same_field: same_field(automation, element),
            password: field.CurrentIsPassword().map_or(true, |v| v.as_bool()),
            read_only: value.CurrentIsReadOnly().map_or(true, |v| v.as_bool()),
            enabled: field.CurrentIsEnabled().is_ok_and(|v| v.as_bool()),
            edit_control: field
                .CurrentControlType()
                .is_ok_and(|kind| kind == UIA_EditControlTypeId),
            framework: &framework,
            class: &class,
            multiline_window,
        })
    }
}

/// Write the text over the field's selection without moving focus (R3).
/// `commit` is the take's last check, right before the write.
///
/// No TextPattern range is ever used: the Win32 edit proxy takes focus in
/// `Select`, `Move` and `MoveEndpointByRange`.
pub(in crate::insertion::return_to_field) fn write(
    element: &Element,
    text: &str,
    commit: &dyn Fn() -> bool,
    uncommit: &dyn Fn(),
) -> Write {
    let Some(_apartment) = Apartment::enter() else {
        return Write::NotTried;
    };
    let Some(automation) = automation() else {
        return Write::NotTried;
    };
    // SAFETY: UIA call inside an MTA apartment.
    let Ok(value) = (unsafe {
        element
            .element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
    }) else {
        return Write::NotTried;
    };
    // Refuse any other field before anything in it is read.
    let (allowed, window) = with_facts(automation, element, &value, |facts| {
        (
            facts.same_field && !facts.password && !facts.read_only && facts.plain_text_box(),
            facts.edit_window().then(|| edit_window(element)).flatten(),
        )
    });
    if !allowed {
        return Write::NotTried;
    }
    let Some(before) = value_of(&value) else {
        return Write::NotTried;
    };
    let selected = window.and_then(selection);
    let Some(planned) = with_facts(automation, element, &value, |facts| {
        splice::plan(facts, &before, selected, text)
    }) else {
        return Write::NotTried;
    };
    if !commit() {
        return Write::Discarded;
    }
    // The whole value is replaced, so anything that changed since the plan
    // would be lost. Every other question is asked first, and the value is
    // read last, so typing has as little time as possible to slip in.
    let ready = with_facts(automation, element, &value, |facts| {
        facts.same_field && !facts.password && !facts.read_only && facts.enabled
    }) && window.and_then(selection) == selected
        && is_focused(element) == Some(false)
        && value_of(&value).as_ref() == Some(&before);
    if !ready {
        uncommit();
        return Write::NotTried;
    }
    // SAFETY: a live pattern inside an MTA apartment.
    let failed = unsafe { value.SetValue(&BSTR::from_wide(&planned.value)) }
        .err()
        .map(|error| error.code().0 as u32);
    let mut outcome = Outcome::Unconfirmed;
    for _ in 0..5 {
        thread::sleep(Duration::from_millis(20));
        let after = value_of(&value);
        outcome = splice::outcome(failed, &before, &planned.value, after.as_deref());
        if outcome != Outcome::Unconfirmed {
            break;
        }
    }
    match outcome {
        Outcome::Written => {
            // Where a paste would leave it. EM_SETSEL moves no focus; the text
            // is confirmed, so a failure here changes nothing.
            if let Some((window, caret)) = window.zip(planned.caret) {
                let _ = send(window, EM_SETSEL, WPARAM(caret), LPARAM(caret as isize));
            }
            Write::Written
        }
        // Refused outright: nothing was written, so the take can be cancelled again.
        Outcome::Untouched => {
            uncommit();
            Write::NotTried
        }
        Outcome::Unconfirmed => Write::Unconfirmed,
    }
}
