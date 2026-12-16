use super::*;
use crate::command_mode::{
    selection::policy::{
        classify, is_embedded_terminal_label, is_embedded_terminal_structural, Content, MAX,
    },
    Reason,
};
use std::time::Instant;
use windows::Win32::UI::Accessibility::{
    IUIAutomationTextPattern, IUIAutomationTextRange, IUIAutomationValuePattern,
    TextPatternRangeEndpoint_End as END, TextPatternRangeEndpoint_Start as START,
    UIA_TextPatternId, UIA_ValuePatternId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

pub(crate) struct Field {
    element: Element,
    range: IUIAutomationTextRange,
}
// SAFETY: UIA objects are created and compared in the process-wide MTA.
unsafe impl Send for Field {}
unsafe impl Sync for Field {}

fn allowed(pid: u32) -> bool {
    use windows::{
        core::PWSTR,
        Win32::{
            Foundation::CloseHandle,
            System::Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
    };
    let mut buf = [0u16; 1024];
    let mut size = buf.len() as u32;
    // SAFETY: bounded output and a process handle closed on both paths.
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let result = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(handle);
        if result.is_err() {
            return false;
        }
    }
    let name = String::from_utf16_lossy(&buf[..size as usize]).to_ascii_lowercase();
    matches!(
        name.rsplit('\\').next(),
        Some(
            "notepad.exe"
                | "wordpad.exe"
                | "winword.exe"
                | "outlook.exe"
                | "chrome.exe"
                | "firefox.exe"
                | "msedge.exe"
                | "brave.exe"
                | "slack.exe"
                | "code.exe"
                | "obsidian.exe"
                | "notion.exe"
                | "teams.exe"
                | "ms-teams.exe"
        )
    )
}

unsafe fn reject_embedded_terminal(
    focused: &IUIAutomationElement,
    deadline: Instant,
) -> Result<(), Reason> {
    let walker = automation()
        .ok_or(Reason::Unknown)?
        .ControlViewWalker()
        .map_err(|_| Reason::Unknown)?;
    let mut node = focused.clone();
    for depth in 0..=12 {
        if Instant::now() >= deadline {
            return Err(Reason::Timeout);
        }
        if depth > 0
            && node
                .CurrentControlType()
                .is_ok_and(|ct| ct == UIA_WindowControlTypeId)
        {
            break;
        }
        for attr in [
            node.CurrentAutomationId(),
            node.CurrentClassName(),
            node.CurrentLocalizedControlType(),
        ] {
            if let Ok(bstr) = attr {
                if is_embedded_terminal_structural(&bstr.to_string()) {
                    return Err(Reason::SecureOrUnsupported);
                }
            }
        }
        if depth <= 1 {
            if let Ok(name) = node.CurrentName() {
                if is_embedded_terminal_label(&name.to_string()) {
                    return Err(Reason::SecureOrUnsupported);
                }
            }
        }
        match walker.GetParentElement(&node) {
            Ok(parent) => node = parent,
            Err(_) => break,
        }
    }
    Ok(())
}

pub(crate) fn read(
    deadline: Instant,
    expected: Option<&Field>,
) -> Result<(Field, Content), Reason> {
    let _apartment = Apartment::enter().ok_or(Reason::Unknown)?;
    let check = || {
        if Instant::now() >= deadline {
            Err(Reason::Timeout)
        } else {
            Ok(())
        }
    };
    check()?;
    let (element, secure) = focused().ok_or(Reason::Unknown)?;
    if secure || element.window == 0 {
        return Err(Reason::SecureOrUnsupported);
    }
    let unknown = |_: windows::core::Error| Reason::Unknown;
    // SAFETY: all UIA calls use live MTA interfaces and an initialized process ID.
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        if element.element.CurrentProcessId().map_err(unknown)? as u32 != pid || !allowed(pid) {
            return Err(Reason::SecureOrUnsupported);
        }
        if expected.is_some_and(|field| is_focused(&field.element) != Some(true)) {
            return Err(Reason::FocusChanged);
        }
        let value: IUIAutomationValuePattern = element
            .element
            .GetCurrentPatternAs(UIA_ValuePatternId)
            .map_err(unknown)?;
        if value.CurrentIsReadOnly().map_err(unknown)?.as_bool()
            || !element
                .element
                .CurrentIsEnabled()
                .map_err(unknown)?
                .as_bool()
        {
            return Err(Reason::Unknown);
        }
        let pattern: IUIAutomationTextPattern = element
            .element
            .GetCurrentPatternAs(UIA_TextPatternId)
            .map_err(unknown)?;
        let ranges = pattern.GetSelection().map_err(unknown)?;
        if ranges.Length().map_err(unknown)? != 1 {
            return Err(Reason::Unknown);
        }
        let range = ranges.GetElement(0).map_err(unknown)?;
        if let Some(old) = expected {
            if !range.Compare(&old.range).map_err(unknown)?.as_bool() {
                return Err(Reason::SelectionChanged);
            }
        }
        let collapsed = range
            .CompareEndpoints(START, &range, END)
            .map_err(unknown)?
            == 0;
        check()?;
        if element
            .element
            .CurrentIsPassword()
            .map_or(true, |v| v.as_bool())
        {
            return Err(Reason::SecureOrUnsupported);
        }
        reject_embedded_terminal(&element.element, deadline)?;
        let text = if collapsed {
            String::new()
        } else {
            let text = range.GetText((MAX + 1) as i32).map_err(unknown)?;
            if text.is_empty() {
                return Err(Reason::Unknown);
            }
            String::from_utf16(&text).map_err(|_| Reason::Unknown)?
        };
        let content = classify(false, true, 1, Some(text.encode_utf16().count()), || {
            Ok(text)
        })?;
        // Reading can cross process boundaries. Verify the range again after
        // the text read, including the collapsed-caret case.
        let current = pattern.GetSelection().map_err(unknown)?;
        if current.Length().map_err(unknown)? != 1
            || !current
                .GetElement(0)
                .map_err(unknown)?
                .Compare(&range)
                .map_err(unknown)?
                .as_bool()
        {
            return Err(Reason::SelectionChanged);
        }
        if is_focused(&element) != Some(true) {
            return Err(Reason::FocusChanged);
        }
        check()?;
        Ok((Field { element, range }, content))
    }
}
