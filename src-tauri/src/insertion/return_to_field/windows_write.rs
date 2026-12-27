//! Compiled inside return_to_field::windows to share the captured MTA element.
//! The straight write: the field's value set whole through ValuePattern, only
//! as [`splice::plan`] allows, and believed only when it reads back. Nothing
//! here moves focus, and no field text is kept or logged.
use super::super::splice::{self, Facts, Outcome, View};
use super::*;
use windows::core::BSTR;
use windows::Win32::UI::Accessibility::{
    IUIAutomationTextPattern, IUIAutomationTextRange, IUIAutomationValuePattern,
    TextPatternRangeEndpoint_End as END, TextPatternRangeEndpoint_Start as START,
    TextUnit_Character, UIA_EditControlTypeId, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW, GetWindowThreadProcessId, ES_MULTILINE, GWL_STYLE,
};

/// The field's value and selection, as read together.
#[derive(PartialEq, Eq)]
struct Contents {
    value: Vec<u16>,
    document: Option<Vec<u16>>,
    selection: Option<(Vec<u16>, Vec<u16>)>,
}

impl Contents {
    fn view(&self) -> Option<View<'_>> {
        self.document.as_deref().map(|document| View {
            document,
            selection: self
                .selection
                .as_ref()
                .map(|(prefix, selected)| (prefix.as_slice(), selected.as_slice())),
        })
    }
}

fn text_of(range: &IUIAutomationTextRange) -> Option<Vec<u16>> {
    // SAFETY: a live range inside an MTA apartment. One unit past the cap, so
    // a truncated document is never taken for the whole one.
    let text = unsafe { range.GetText(splice::MAX_VALUE as i32 + 1) }.ok()?;
    Some(text.to_vec())
}

fn selected(
    pattern: &IUIAutomationTextPattern,
    document: &IUIAutomationTextRange,
) -> Option<(Vec<u16>, Vec<u16>)> {
    // SAFETY: live pattern and ranges inside an MTA apartment; the prefix is
    // a range of our own, so moving its end moves nothing in the field.
    unsafe {
        let ranges = pattern.GetSelection().ok()?;
        if ranges.Length().ok()? != 1 {
            return None;
        }
        let selection = ranges.GetElement(0).ok()?;
        let prefix = document.Clone().ok()?;
        prefix.MoveEndpointByRange(END, &selection, START).ok()?;
        Some((text_of(&prefix)?, text_of(&selection)?))
    }
}

fn value_of(pattern: &IUIAutomationValuePattern) -> Option<Vec<u16>> {
    // SAFETY: a live pattern inside an MTA apartment.
    Some(unsafe { pattern.CurrentValue() }.ok()?.to_vec())
}

fn contents(element: &Element, value: &IUIAutomationValuePattern) -> Option<Contents> {
    // SAFETY: UIA calls inside an MTA apartment.
    let pattern: Option<IUIAutomationTextPattern> =
        unsafe { element.element.GetCurrentPatternAs(UIA_TextPatternId) }.ok();
    // SAFETY: as above.
    let range = pattern
        .as_ref()
        .and_then(|pattern| unsafe { pattern.DocumentRange() }.ok());
    Some(Contents {
        value: value_of(value)?,
        document: range.as_ref().and_then(text_of),
        selection: pattern
            .as_ref()
            .zip(range.as_ref())
            .and_then(|(pattern, range)| selected(pattern, range)),
    })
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

/// Put the caret after the written text, where a paste would leave it. Best
/// effort: the text is already confirmed.
fn place_caret(element: &Element, value: &[u16], caret: usize) {
    // UIA moves by characters (a surrogate pair or CRLF may be one), so move
    // by code points and check what the range then covers.
    let Ok(steps) = i32::try_from(char::decode_utf16(value[..caret].iter().copied()).count())
    else {
        return;
    };
    // SAFETY: UIA calls inside an MTA apartment on ranges of our own.
    unsafe {
        let Ok(pattern) = element
            .element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
        else {
            return;
        };
        let Ok(range) = pattern.DocumentRange() else {
            return;
        };
        if range.MoveEndpointByRange(END, &range, START).is_err()
            || range.Move(TextUnit_Character, steps).is_err()
        {
            return;
        }
        let Ok(prefix) = pattern.DocumentRange() else {
            return;
        };
        if prefix.MoveEndpointByRange(END, &range, START).is_ok()
            && text_of(&prefix).as_deref() == Some(&value[..caret])
        {
            let _ = range.Select();
        }
    }
}

/// Write the text over the field's selection without moving focus (R3).
/// `commit` is the take's last check, right before the write.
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
    // Refuse a protected field before anything in it is read.
    if with_facts(automation, element, &value, |facts| {
        !facts.same_field || facts.password || facts.read_only || !facts.edit_control
    }) {
        return Write::NotTried;
    }
    let Some(before) = contents(element, &value) else {
        return Write::NotTried;
    };
    let Some(planned) = with_facts(automation, element, &value, |facts| {
        splice::plan(facts, &before.value, before.view(), text)
    }) else {
        return Write::NotTried;
    };
    if !commit() {
        return Write::Discarded;
    }
    // The whole value is replaced, so anything that changed since the plan
    // would be lost: check again at the write itself.
    let unchanged = contents(element, &value).is_some_and(|now| now == before)
        && with_facts(automation, element, &value, |facts| {
            facts.same_field && !facts.password && !facts.read_only && facts.enabled
        });
    if !unchanged {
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
        outcome = splice::outcome(failed, &before.value, &planned.value, after.as_deref());
        if outcome != Outcome::Unconfirmed {
            break;
        }
    }
    match outcome {
        Outcome::Written => {
            if let Some(caret) = planned.caret {
                place_caret(element, &planned.value, caret);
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
