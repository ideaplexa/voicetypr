//! Read-only Windows UIA surrounding-text capture.
//! Every blocking call enters and leaves a short-lived COM MTA apartment;
//! no COM interface pointer ever crosses threads or is stored in `Session`.
use super::windows_policy::{
    decode_utf16_bounded, decode_window_title, extract_before_and_selection, windows_app_policy,
};
use super::Status;
use crate::ai::context_reference::ContextReference;
use crate::command_mode::selection::policy::{
    is_embedded_terminal_label, is_embedded_terminal_structural,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetDim, SafeArrayGetElemsize,
    SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation2, IUIAutomationElement, IUIAutomationTextPattern,
    IUIAutomationTextRange, TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start,
    TextUnit_Character, UIA_TextPatternId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, GA_ROOT,
};

const UIA_TIMEOUT_MS: u32 = 100;
const MAX_RUNTIME_ID_LEN: i32 = 64;
const MAX_ANCESTOR_DEPTH: usize = 32;
const MAX_UIA_READ_UTF16: usize = 4_096;

/// Validated target identity stored across capture and pre-Polish validation.
/// Contains only plain data (`Send + Sync`), never raw COM pointers.
pub(crate) struct Target {
    hwnd: isize,
    pid: u32,
    runtime_id: Vec<i32>,
}

pub(super) struct Captured {
    pub target: Target,
    pub reference: ContextReference,
    pub partial: bool,
}

struct ComApartment;

impl ComApartment {
    fn enter() -> Result<Self, Status> {
        // SAFETY: initialize COM on this blocking worker thread; only pair with
        // CoUninitialize when CoInitializeEx returned S_OK or S_FALSE.
        // RPC_E_CHANGED_MODE means the thread is already in another apartment (e.g. STA);
        // fail closed without calling CoUninitialize.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self)
        } else {
            Err(Status::Denied)
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: paired with S_OK/S_FALSE from CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: valid handle returned by OpenProcess.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

struct OwnedSafeArray(*mut SAFEARRAY);

impl Drop for OwnedSafeArray {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: SAFEARRAY ownership transferred from IUIAutomationElement::GetRuntimeId.
            unsafe {
                let _ = SafeArrayDestroy(self.0);
            }
        }
    }
}

struct SafeArrayAccessGuard(*mut SAFEARRAY);

impl Drop for SafeArrayAccessGuard {
    fn drop(&mut self) {
        // SAFETY: paired with a successful SafeArrayAccessData on the same SAFEARRAY.
        unsafe {
            let _ = SafeArrayUnaccessData(self.0);
        }
    }
}

fn check(deadline: Instant, cancelled: &AtomicBool) -> Result<(), Status> {
    if cancelled.load(Ordering::Acquire) || Instant::now() >= deadline {
        Err(Status::Timeout)
    } else {
        Ok(())
    }
}

fn create_automation_with_timeout(timeout_ms: u32) -> Result<IUIAutomation2, Status> {
    let timeout_ms = timeout_ms.clamp(1, UIA_TIMEOUT_MS);
    // SAFETY: called inside an active COM MTA apartment on this worker thread.
    unsafe {
        let automation: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .map_err(|_| Status::Denied)?;
        automation
            .SetConnectionTimeout(timeout_ms)
            .map_err(|_| Status::Denied)?;
        automation
            .SetTransactionTimeout(timeout_ms)
            .map_err(|_| Status::Denied)?;
        Ok(automation)
    }
}

fn create_automation() -> Result<IUIAutomation2, Status> {
    create_automation_with_timeout(UIA_TIMEOUT_MS)
}

fn foreground_window_and_pid() -> Result<(isize, u32), Status> {
    // SAFETY: read-only Win32 window and thread process queries.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return Err(Status::Denied);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return Err(Status::Denied);
        }
        Ok((hwnd.0 as isize, pid))
    }
}

fn process_image_path(pid: u32) -> Result<String, Status> {
    if pid == 0 {
        return Err(Status::Denied);
    }
    // SAFETY: bounded UTF-16 output buffer and handle closed via OwnedHandle.
    let handle = OwnedHandle(
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
            .map_err(|_| Status::Denied)?,
    );
    let mut buf = [0u16; 1024];
    let mut size = buf.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .map_err(|_| Status::Denied)?;
    }
    String::from_utf16(&buf[..size as usize]).map_err(|_| Status::Denied)
}

fn verify_focused_element(element: &IUIAutomationElement, pid: u32) -> Result<(), Status> {
    // SAFETY: UIA calls run inside the current thread's active MTA apartment.
    unsafe {
        let element_pid = element
            .CurrentProcessId()
            .map_err(|_| Status::Unsupported)?;
        if element_pid <= 0 || element_pid as u32 != pid {
            return Err(Status::TargetChanged);
        }
        // Fail closed: missing or errored protection status is never treated as false.
        if !matches!(element.CurrentIsPassword(), Ok(v) if !v.as_bool()) {
            return Err(Status::Secure);
        }
        if !matches!(element.CurrentHasKeyboardFocus(), Ok(v) if v.as_bool()) {
            return Err(Status::TargetChanged);
        }
        Ok(())
    }
}

/// Read the foreground window title only in memory for project vocabulary matching.
fn focused_window_title(
    pid: u32,
    max_chars: usize,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Option<String> {
    check(deadline, cancelled).ok()?;
    if keytrigger::backend::secure_input_enabled() {
        return None;
    }
    let (hwnd, foreground_pid) = foreground_window_and_pid().ok()?;
    if foreground_pid != pid {
        return None;
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return None;
    }
    let timeout_ms = remaining.as_millis().clamp(1, u128::from(UIA_TIMEOUT_MS)) as u32;
    let _apartment = ComApartment::enter().ok()?;
    let automation = create_automation_with_timeout(timeout_ms).ok()?;
    check(deadline, cancelled).ok()?;
    // SAFETY: UIA calls run inside the current thread's active MTA apartment.
    let focused = unsafe { automation.GetFocusedElement() }.ok()?;
    verify_focused_element(&focused, pid).ok()?;
    check(deadline, cancelled).ok()?;
    // SAFETY: UIA calls run inside the current thread's active MTA apartment.
    let walker = unsafe { automation.ControlViewWalker() }.ok()?;
    let mut node = focused;
    let mut title = None;
    for _ in 0..=MAX_ANCESTOR_DEPTH {
        check(deadline, cancelled).ok()?;
        // SAFETY: UIA calls run inside the current thread's active MTA apartment.
        unsafe {
            if node
                .CurrentControlType()
                .is_ok_and(|control_type| control_type == UIA_WindowControlTypeId)
            {
                let native = node.CurrentNativeWindowHandle().ok()?;
                if native.0.is_null() {
                    return None;
                }
                let root = GetAncestor(native, GA_ROOT);
                let resolved = if root.0.is_null() { native } else { root };
                if resolved.0 as isize != hwnd {
                    return None;
                }
                title = Some(node.CurrentName().ok()?);
                break;
            }
            let parent = walker.GetParentElement(&node).ok()?;
            if automation
                .CompareElements(&node, &parent)
                .is_ok_and(|same| same.as_bool())
            {
                return None;
            }
            node = parent;
        }
    }
    let title = title?;
    check(deadline, cancelled).ok()?;
    if foreground_window_and_pid().ok()? != (hwnd, pid)
        || keytrigger::backend::secure_input_enabled()
    {
        return None;
    }
    decode_window_title(&title, max_chars)
}

pub(super) fn matched_projects_in_focused_window(
    pid: u32,
    settings: &crate::writing::WritingSettings,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Vec<String> {
    if check(deadline, cancelled).is_err() {
        return Vec::new();
    }
    // Fail closed on unknown processes and password managers; terminals still match.
    let Ok(path) = process_image_path(pid) else {
        return Vec::new();
    };
    if matches!(windows_app_policy(&path), Err(Status::Secure)) {
        return Vec::new();
    }
    focused_window_title(pid, 512, deadline, cancelled)
        .map(|title| crate::writing::vocabulary_scope::match_projects_in_title(&title, settings))
        .unwrap_or_default()
}

fn reject_embedded_terminal(
    automation: &IUIAutomation2,
    focused: &IUIAutomationElement,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<(), Status> {
    // SAFETY: UIA calls run inside the current thread's active MTA apartment.
    unsafe {
        let walker = automation
            .ControlViewWalker()
            .map_err(|_| Status::Unsupported)?;
        let root = automation.GetRootElement().ok();
        let mut node = focused.clone();
        let mut reached_boundary = false;
        for depth in 0..=MAX_ANCESTOR_DEPTH {
            check(deadline, cancelled)?;
            if depth > 0
                && node
                    .CurrentControlType()
                    .is_ok_and(|ct| ct == UIA_WindowControlTypeId)
            {
                reached_boundary = true;
                break;
            }
            for bstr in [
                node.CurrentAutomationId(),
                node.CurrentClassName(),
                node.CurrentLocalizedControlType(),
            ]
            .into_iter()
            .flatten()
            {
                if is_embedded_terminal_structural(&bstr.to_string()) {
                    return Err(Status::Unsupported);
                }
            }
            if depth <= 1 {
                if let Ok(name) = node.CurrentName() {
                    if is_embedded_terminal_label(&name.to_string()) {
                        return Err(Status::Unsupported);
                    }
                }
            }
            match walker.GetParentElement(&node) {
                Ok(parent) => {
                    if automation
                        .CompareElements(&node, &parent)
                        .is_ok_and(|same| same.as_bool())
                        || root.as_ref().is_some_and(|r| {
                            automation
                                .CompareElements(&parent, r)
                                .is_ok_and(|same| same.as_bool())
                        })
                    {
                        reached_boundary = true;
                        break;
                    }
                    node = parent;
                }
                Err(_) => {
                    check(deadline, cancelled)?;
                    return Err(Status::Unsupported);
                }
            }
        }
        if !reached_boundary {
            return Err(Status::Unsupported);
        }
        Ok(())
    }
}

fn text_pattern(element: &IUIAutomationElement) -> Result<IUIAutomationTextPattern, Status> {
    // SAFETY: GetSelection only needs IUIAutomationTextPattern.
    unsafe {
        element
            .GetCurrentPatternAs(UIA_TextPatternId)
            .map_err(|_| Status::Unsupported)
    }
}

fn runtime_id(element: &IUIAutomationElement) -> Result<Vec<i32>, Status> {
    // SAFETY: GetRuntimeId returns an owned SAFEARRAY of i32 values.
    let raw = unsafe { element.GetRuntimeId() }.map_err(|_| Status::Unsupported)?;
    if raw.is_null() {
        return Err(Status::Unsupported);
    }
    let array = OwnedSafeArray(raw);
    unsafe {
        if SafeArrayGetDim(array.0) != 1
            || SafeArrayGetElemsize(array.0) != std::mem::size_of::<i32>() as u32
        {
            return Err(Status::Unsupported);
        }
        let lbound = SafeArrayGetLBound(array.0, 1).map_err(|_| Status::Unsupported)?;
        let ubound = SafeArrayGetUBound(array.0, 1).map_err(|_| Status::Unsupported)?;
        let count = ubound
            .checked_sub(lbound)
            .and_then(|diff| diff.checked_add(1))
            .ok_or(Status::Unsupported)?;
        if !(1..=MAX_RUNTIME_ID_LEN).contains(&count) {
            return Err(Status::Unsupported);
        }
        let mut data = std::ptr::null_mut();
        SafeArrayAccessData(array.0, &mut data).map_err(|_| Status::Unsupported)?;
        let _unaccess = SafeArrayAccessGuard(array.0);
        let typed = data.cast::<i32>();
        if typed.is_null() || !typed.is_aligned() {
            return Err(Status::Unsupported);
        }
        Ok(std::slice::from_raw_parts(typed, count as usize).to_vec())
    }
}

fn read_range_text(
    range: &IUIAutomationTextRange,
    read_utf16_limit: usize,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<(String, bool), Status> {
    check(deadline, cancelled)?;
    // SAFETY: UIA range read bounded by `read_utf16_limit` inside the active MTA apartment.
    let bstr =
        unsafe { range.GetText(read_utf16_limit as i32) }.map_err(|_| Status::Unsupported)?;
    check(deadline, cancelled)?;
    if bstr.len() > read_utf16_limit.saturating_mul(2) {
        return Err(Status::Unsupported);
    }
    let hit_cap = bstr.len() >= read_utf16_limit;
    let text = decode_utf16_bounded(&bstr).ok_or(Status::Unsupported)?;
    Ok((text, hit_cap))
}

fn read_before_text(
    selected: &IUIAutomationTextRange,
    max_chars: usize,
    read_utf16_limit: usize,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<String, Status> {
    check(deadline, cancelled)?;
    // SAFETY: Clone/MoveEndpoint calls stay on the owning MTA thread.
    let preceding = unsafe { selected.Clone() }.map_err(|_| Status::Unsupported)?;
    unsafe {
        preceding
            .MoveEndpointByRange(
                TextPatternRangeEndpoint_End,
                selected,
                TextPatternRangeEndpoint_Start,
            )
            .map_err(|_| Status::Unsupported)?;
    }
    let moved = unsafe {
        preceding.MoveEndpointByUnit(
            TextPatternRangeEndpoint_Start,
            TextUnit_Character,
            -(max_chars as i32),
        )
    }
    .map_err(|_| Status::Unsupported)?;
    if moved == 0 {
        return Ok(String::new());
    }
    if moved > 0 {
        return Err(Status::Unsupported);
    }
    let (text, hit_cap) = read_range_text(&preceding, read_utf16_limit, deadline, cancelled)?;
    if hit_cap {
        // GetText(read_utf16_limit) truncates from the start of the range, which would
        // drop the suffix immediately preceding the cursor; fail closed on this channel.
        return Err(Status::Unsupported);
    }
    Ok(text)
}

pub(super) fn capture(
    local: bool,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<Captured, Status> {
    check(deadline, cancelled)?;
    let (hwnd, pid) = foreground_window_and_pid()?;
    let path = process_image_path(pid)?;
    windows_app_policy(&path)?;
    drop(path);

    check(deadline, cancelled)?;
    let _apartment = ComApartment::enter()?;
    let automation = create_automation()?;
    check(deadline, cancelled)?;
    // SAFETY: UIA calls run inside the current thread's active MTA apartment.
    let focused = unsafe { automation.GetFocusedElement() }.map_err(|_| Status::Unsupported)?;
    verify_focused_element(&focused, pid)?;
    reject_embedded_terminal(&automation, &focused, deadline, cancelled)?;

    check(deadline, cancelled)?;
    let pattern = text_pattern(&focused)?;
    let ranges = unsafe { pattern.GetSelection() }.map_err(|_| Status::Unsupported)?;
    if unsafe { ranges.Length() }.map_err(|_| Status::Unsupported)? != 1 {
        return Err(Status::Unsupported);
    }
    let selected = unsafe { ranges.GetElement(0) }.map_err(|_| Status::Unsupported)?;
    let max_chars = if local { 256usize } else { 1_000usize };
    // Read up to 2*max_chars + 1 UTF-16 units (capped at 4096) so surrogate pairs/CRLF
    // never truncate nearest-to-cursor text and over-limit selections trigger `Partial`.
    let read_utf16_limit = max_chars
        .saturating_mul(2)
        .saturating_add(1)
        .min(MAX_UIA_READ_UTF16);

    check(deadline, cancelled)?;
    let cmp = unsafe {
        selected.CompareEndpoints(
            TextPatternRangeEndpoint_Start,
            &selected,
            TextPatternRangeEndpoint_End,
        )
    }
    .map_err(|_| Status::Unsupported)?;
    let selection = if cmp != 0 {
        read_range_text(&selected, read_utf16_limit, deadline, cancelled)
    } else {
        Ok((String::new(), false))
    };
    let before = read_before_text(&selected, max_chars, read_utf16_limit, deadline, cancelled);

    let (before_text, before_partial) = match before {
        Ok(text) => (text, false),
        Err(Status::Unsupported) => (String::new(), true),
        Err(error) => return Err(error),
    };
    let (selection_text, selection_partial) = match selection {
        Ok((text, hit_cap)) => (text, hit_cap),
        Err(Status::Unsupported) => (String::new(), true),
        Err(error) => return Err(error),
    };
    if before_text.is_empty() && selection_text.is_empty() {
        return Err(Status::Unsupported);
    }

    // Re-verify foreground window, focused element identity, selection range,
    // and password state before accepting any captured text.
    check(deadline, cancelled)?;
    if foreground_window_and_pid().map_err(|_| Status::TargetChanged)? != (hwnd, pid) {
        return Err(Status::TargetChanged);
    }
    let focused_after =
        unsafe { automation.GetFocusedElement() }.map_err(|_| Status::TargetChanged)?;
    if !unsafe { automation.CompareElements(&focused, &focused_after) }
        .is_ok_and(|same| same.as_bool())
    {
        return Err(Status::TargetChanged);
    }
    verify_focused_element(&focused_after, pid)?;
    let ranges_after = unsafe { pattern.GetSelection() }.map_err(|_| Status::TargetChanged)?;
    if unsafe { ranges_after.Length() }.map_err(|_| Status::TargetChanged)? != 1 {
        return Err(Status::TargetChanged);
    }
    let selected_after =
        unsafe { ranges_after.GetElement(0) }.map_err(|_| Status::TargetChanged)?;
    if !unsafe { selected_after.Compare(&selected) }.is_ok_and(|same| same.as_bool()) {
        return Err(Status::TargetChanged);
    }
    let runtime_id = runtime_id(&focused_after)?;

    let (reference, bounded_partial) =
        extract_before_and_selection(&before_text, &selection_text, local)
            .ok_or(Status::Unsupported)?;
    check(deadline, cancelled)?;
    Ok(Captured {
        target: Target {
            hwnd,
            pid,
            runtime_id,
        },
        reference,
        partial: before_partial || selection_partial || bounded_partial,
    })
}

pub(super) fn validate(target: &Target, deadline: Instant) -> Result<(), Status> {
    let cancelled = AtomicBool::new(false);
    check(deadline, &cancelled)?;
    if foreground_window_and_pid().map_err(|_| Status::TargetChanged)? != (target.hwnd, target.pid)
    {
        return Err(Status::TargetChanged);
    }

    let _apartment = ComApartment::enter()?;
    let automation = create_automation()?;
    check(deadline, &cancelled)?;
    // SAFETY: UIA calls run inside the current thread's active MTA apartment.
    let focused = unsafe { automation.GetFocusedElement() }.map_err(|_| Status::TargetChanged)?;
    verify_focused_element(&focused, target.pid)?;
    let current_id = runtime_id(&focused).map_err(|_| Status::TargetChanged)?;
    if current_id != target.runtime_id {
        return Err(Status::TargetChanged);
    }
    check(deadline, &cancelled)?;
    if foreground_window_and_pid().map_err(|_| Status::TargetChanged)? != (target.hwnd, target.pid)
    {
        return Err(Status::TargetChanged);
    }
    Ok(())
}
