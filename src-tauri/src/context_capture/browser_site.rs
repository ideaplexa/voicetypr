//! Bounded, ephemeral browser URL -> category extraction.
//!
//! Raw URLs are parsed in memory inside the platform helper and dropped before
//! returning a take-scoped host/category pair. Only one native worker may be outstanding at
//! a time (a timed-out worker retains its lease until it exits).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tauri::{AppHandle, Manager};

use crate::writing::browser_site::BrowserSite;

static SITE_WORKER: AtomicBool = AtomicBool::new(false);

struct SiteWorker;

impl SiteWorker {
    fn claim() -> Option<Self> {
        SITE_WORKER
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for SiteWorker {
    fn drop(&mut self) {
        SITE_WORKER.store(false, Ordering::Release);
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn is_macos_browser_bundle(bundle_id: &str) -> bool {
    matches!(
        bundle_id,
        "com.apple.Safari"
            | "com.google.Chrome"
            | "com.google.Chrome.beta"
            | "com.google.Chrome.canary"
            | "com.microsoft.edgemac"
            | "com.brave.Browser"
            | "company.thebrowser.Browser"
            | "org.mozilla.firefox"
            | "at.studio.AsideBrowser"
            | "com.vivaldi.Vivaldi"
            | "com.operasoftware.Opera"
            | "app.zen-browser.zen"
    )
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn is_windows_browser_process_path(process_path: &str) -> bool {
    let Some(file_name) = process_path.rsplit(['/', '\\']).next() else {
        return false;
    };
    let stem = file_name
        .rsplit_once('.')
        .map(|(base, _ext)| base)
        .unwrap_or(file_name)
        .to_ascii_lowercase();
    matches!(
        stem.as_str(),
        "chrome" | "msedge" | "brave" | "firefox" | "arc" | "vivaldi" | "opera" | "zen"
    )
}

#[cfg(target_os = "macos")]
pub(super) struct SiteTarget {
    pub(super) pid: i32,
    pub(super) window_id: u32,
    pub(super) bundle_id: String,
}

#[cfg(target_os = "windows")]
pub(super) struct SiteTarget {
    pub(super) hwnd: isize,
    pub(super) pid: u32,
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(super) struct SiteTarget;

pub(super) fn spawn_capture(
    app: &AppHandle,
    generation: u64,
    input_at_press: keytrigger::SecureInputState,
    key_downs_at_press: u64,
    target: SiteTarget,
) {
    let Some(worker) = SiteWorker::claim() else {
        crate::recording::queue::finish_site_capture(generation);
        return;
    };
    let cancelled = super::session::cancellation_token(generation)
        .unwrap_or_else(|| std::sync::Arc::new(AtomicBool::new(false)));
    let deadline = Instant::now() + super::BUDGET;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let capture_cancelled = cancelled.clone();
        let extracted = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            tauri::async_runtime::spawn_blocking(move || {
                let _worker = worker;
                platform_capture(target, key_downs_at_press, deadline, &capture_cancelled)
            }),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();

        let field_still_focused =
            crate::recording::queue::field(generation).is_none_or(|field| field.has_focus());
        if let Some(site) = extracted
            .filter(|_| field_still_focused && keytrigger::text_key_downs() == key_downs_at_press)
        {
            let state = app.state::<crate::state::AppState>();
            super::hint::publish_browser_site(&state, generation, &site, || {
                keytrigger::text_key_downs() != key_downs_at_press
                    || super::hint::secure_input_since(
                        input_at_press,
                        state.trigger_engine.secure_input_state(),
                        keytrigger::backend::secure_input_enabled(),
                    )
            });
        }
        crate::recording::queue::finish_site_capture(generation);
    });
}

#[cfg(target_os = "macos")]
fn platform_capture(
    target: SiteTarget,
    key_downs_at_press: u64,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Option<BrowserSite> {
    super::macos::capture_browser_site_category(
        target.pid,
        target.window_id,
        &target.bundle_id,
        key_downs_at_press,
        deadline,
        cancelled,
    )
}

#[cfg(target_os = "windows")]
fn platform_capture(
    target: SiteTarget,
    key_downs_at_press: u64,
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Option<BrowserSite> {
    windows::capture_browser_site_category(
        target.hwnd,
        target.pid,
        key_downs_at_press,
        deadline,
        cancelled,
    )
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn platform_capture(
    _target: SiteTarget,
    _key_downs_at_press: u64,
    _deadline: Instant,
    _cancelled: &AtomicBool,
) -> Option<BrowserSite> {
    None
}

#[cfg(target_os = "macos")]
fn current_site() -> Option<BrowserSite> {
    if keytrigger::backend::secure_input_enabled() {
        return None;
    }
    let _worker = SiteWorker::claim()?;
    let (pid, window_id) = super::hint::frontmost_pid_and_window()?;
    let (_, bundle_id) = super::macos_policy::hint_and_bundle_for_process(pid)?;
    let bundle_id = bundle_id?;
    super::macos::capture_browser_site_category(
        pid,
        window_id?,
        &bundle_id,
        keytrigger::text_key_downs(),
        Instant::now() + super::BUDGET,
        &AtomicBool::new(false),
    )
}

#[cfg(target_os = "windows")]
fn current_site() -> Option<BrowserSite> {
    if keytrigger::backend::secure_input_enabled() {
        return None;
    }
    let _worker = SiteWorker::claim()?;
    let (hwnd, pid) = foreground_window_and_pid()?;
    windows::capture_browser_site_category(
        hwnd,
        pid,
        keytrigger::text_key_downs(),
        Instant::now() + super::BUDGET,
        &AtomicBool::new(false),
    )
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn current_site() -> Option<BrowserSite> {
    None
}

/// Live active-tab host for fail-closed website revalidation. The raw URL is
/// parsed only inside the platform capture and dropped before this host returns.
pub(crate) fn frontmost_host() -> Option<String> {
    current_site().map(|site| site.host)
}

#[cfg(target_os = "windows")]
pub(super) fn foreground_window_and_pid() -> Option<(isize, u32)> {
    use ::windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };
    // SAFETY: GetForegroundWindow and GetWindowThreadProcessId only read window/thread state.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (pid != 0).then_some((hwnd.0 as isize, pid))
    }
}

#[cfg(target_os = "windows")]
pub(super) fn hint_for_windows_process(pid: u32) -> Option<(crate::writing::ContextHint, bool)> {
    let path = windows::process_image_path(pid)?;
    let is_browser = is_windows_browser_process_path(&path);
    let app_name = path
        .rsplit(['/', '\\'])
        .next()
        .map(|file| {
            file.rsplit_once('.')
                .map(|(base, _)| base)
                .unwrap_or(file)
                .to_string()
        })
        .filter(|s| !s.is_empty());
    Some((
        crate::writing::ContextHint {
            app_name,
            process_path: Some(path),
            ..Default::default()
        },
        is_browser,
    ))
}

#[cfg(target_os = "windows")]
mod windows {
    use super::is_windows_browser_process_path;
    use super::BrowserSite;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;
    use windows::core::PWSTR;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::Accessibility::{
        IUIAutomationElement, IUIAutomationValuePattern, UIA_DocumentControlTypeId,
        UIA_ValuePatternId,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, GA_ROOT,
    };

    const MAX_UIA_URL_UTF16: usize = 8192;
    const MAX_UIA_ANCESTOR_DEPTH: usize = 64;

    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: valid handle returned by OpenProcess.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    pub(super) fn process_image_path(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        // SAFETY: OpenProcess/QueryFullProcessImageNameW read process path with limited info rights.
        let handle = OwnedHandle(
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?,
        );
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        unsafe {
            QueryFullProcessImageNameW(
                handle.0,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .ok()?;
        }
        String::from_utf16(&buf[..len as usize]).ok()
    }

    fn foreground_matches(pinned_hwnd: isize, pinned_pid: u32) -> bool {
        // SAFETY: read-only window/thread queries.
        unsafe {
            let fg = GetForegroundWindow();
            if fg.0 as isize != pinned_hwnd {
                return false;
            }
            let mut fg_pid = 0u32;
            GetWindowThreadProcessId(fg, Some(&mut fg_pid));
            fg_pid == pinned_pid
        }
    }

    pub(super) fn capture_browser_site_category(
        pinned_hwnd: isize,
        pinned_pid: u32,
        key_downs_at_press: u64,
        deadline: Instant,
        cancelled: &AtomicBool,
    ) -> Option<BrowserSite> {
        if pinned_hwnd == 0
            || pinned_pid == 0
            || keytrigger::text_key_downs() != key_downs_at_press
            || cancelled.load(Ordering::Acquire)
            || Instant::now() >= deadline
        {
            return None;
        }
        if !foreground_matches(pinned_hwnd, pinned_pid) {
            return None;
        }
        let path = process_image_path(pinned_pid)?;
        if !is_windows_browser_process_path(&path) {
            return None;
        }

        crate::insertion::return_to_field::windows::with_automation(|automation| {
            if keytrigger::text_key_downs() != key_downs_at_press
                || cancelled.load(Ordering::Acquire)
                || Instant::now() >= deadline
            {
                return None;
            }
            // SAFETY: UIA calls run inside the MTA apartment on the shared singleton.
            unsafe {
                let focused = automation.GetFocusedElement().ok()?;
                let focused_before = focused.clone();
                let el_pid = focused.CurrentProcessId().ok()?;
                if el_pid <= 0 || el_pid as u32 != pinned_pid {
                    return None;
                }
                // Missing or failed password check refuses extraction.
                let is_password = focused.CurrentIsPassword().ok()?.as_bool();
                if is_password {
                    return None;
                }

                let walker = automation.ControlViewWalker().ok()?;
                let mut current: IUIAutomationElement = focused;
                let mut top_document: Option<IUIAutomationElement> = None;
                let mut verified_hwnd = false;
                let mut reached_outer_boundary = false;

                for _ in 0..MAX_UIA_ANCESTOR_DEPTH {
                    if cancelled.load(Ordering::Acquire) || Instant::now() >= deadline {
                        return None;
                    }
                    if let Ok(hwnd) = current.CurrentNativeWindowHandle() {
                        if !hwnd.0.is_null() {
                            let root = GetAncestor(hwnd, GA_ROOT);
                            let resolved = if !root.0.is_null() { root } else { hwnd };
                            if resolved.0 as isize != pinned_hwnd {
                                return None;
                            }
                            verified_hwnd = true;
                        }
                    }
                    if current.CurrentControlType().ok() == Some(UIA_DocumentControlTypeId)
                        && current.CurrentProcessId().ok() == Some(pinned_pid as i32)
                    {
                        top_document = Some(current.clone());
                    }
                    if current
                        .CurrentNativeWindowHandle()
                        .is_ok_and(|h| h == HWND(pinned_hwnd as *mut core::ffi::c_void))
                    {
                        reached_outer_boundary = true;
                        break;
                    }
                    let Ok(parent) = walker.GetParentElement(&current) else {
                        reached_outer_boundary = true;
                        break;
                    };
                    if automation
                        .CompareElements(&current, &parent)
                        .map(|same| same.as_bool())
                        .unwrap_or(true)
                    {
                        reached_outer_boundary = true;
                        break;
                    }
                    current = parent;
                }

                if !verified_hwnd || !reached_outer_boundary {
                    return None;
                }
                let doc = top_document?;
                let pattern: IUIAutomationValuePattern =
                    doc.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
                let bstr = pattern.CurrentValue().ok()?;
                if bstr.is_empty() || bstr.len() > MAX_UIA_URL_UTF16 {
                    return None;
                }
                if keytrigger::text_key_downs() != key_downs_at_press
                    || cancelled.load(Ordering::Acquire)
                    || Instant::now() >= deadline
                    || !foreground_matches(pinned_hwnd, pinned_pid)
                {
                    return None;
                }
                let focused_after = automation.GetFocusedElement().ok()?;
                if !automation
                    .CompareElements(&focused_before, &focused_after)
                    .map(|same| same.as_bool())
                    .unwrap_or(false)
                {
                    return None;
                }
                let url = String::from_utf16(&bstr).ok()?;
                let site = crate::writing::browser_site::site_from_url(&url);
                drop(url);
                site
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_browser_bundle_allowlist_is_exact() {
        for bundle in [
            "com.apple.Safari",
            "com.google.Chrome",
            "com.google.Chrome.beta",
            "com.google.Chrome.canary",
            "com.microsoft.edgemac",
            "com.brave.Browser",
            "company.thebrowser.Browser",
            "org.mozilla.firefox",
            "at.studio.AsideBrowser",
            "com.vivaldi.Vivaldi",
            "com.operasoftware.Opera",
            "app.zen-browser.zen",
        ] {
            assert!(is_macos_browser_bundle(bundle), "{bundle} should match");
        }
        for rejected in [
            "",
            "com.google.Chrome.evil",
            "com.apple.Safari.TechnologyPreview",
            "com.tinyspeck.slackmacgap",
            "com.openai.chat",
        ] {
            assert!(!is_macos_browser_bundle(rejected), "{rejected} must reject");
        }
    }

    #[test]
    fn windows_browser_stem_allowlist_is_exact() {
        for path in [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
            r"C:\Program Files\Mozilla Firefox\firefox.exe",
            r"C:\Users\u\AppData\Local\Arc\arc.exe",
            r"C:\Program Files\Vivaldi\Application\vivaldi.exe",
            r"C:\Program Files\Opera\opera.exe",
            r"C:\Program Files\Zen Browser\zen.exe",
        ] {
            assert!(is_windows_browser_process_path(path), "{path} should match");
        }
        for rejected in [
            r"C:\Windows\System32\cmd.exe",
            r"C:\evil\chrome-fake.exe",
            r"C:\Users\u\AppData\Local\Slack\slack.exe",
        ] {
            assert!(
                !is_windows_browser_process_path(rejected),
                "{rejected} must reject"
            );
        }
    }
}
