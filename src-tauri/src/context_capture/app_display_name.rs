//! One product name per app. Windows reports executable stems (`msedge`, `olk`)
//! and version-info descriptions (`Visual Studio Code`); takes, History,
//! Insights and the app picker all show the name from here. Never returns a
//! path or a window title.

/// Lowercase stem or version-info description -> product name.
const KNOWN: &[(&[&str], &str)] = &[
    (&["msedge", "microsoft edge"], "Microsoft Edge"),
    (&["chrome", "google chrome"], "Google Chrome"),
    (&["firefox", "mozilla firefox"], "Firefox"),
    (&["brave", "brave browser"], "Brave"),
    (&["arc"], "Arc"),
    (&["vivaldi"], "Vivaldi"),
    (&["opera", "opera internet browser"], "Opera"),
    (&["zen", "zen browser"], "Zen"),
    (&["code", "vs code", "visual studio code"], "VS Code"),
    (
        &[
            "code - insiders",
            "vs code insiders",
            "visual studio code - insiders",
        ],
        "VS Code Insiders",
    ),
    (&["cursor"], "Cursor"),
    (&["windsurf"], "Windsurf"),
    (
        &[
            "windowsterminal",
            "wt",
            "windows terminal",
            "windows terminal host",
        ],
        "Windows Terminal",
    ),
    (&["wezterm-gui", "wezterm"], "WezTerm"),
    (&["pwsh", "powershell 7"], "PowerShell 7"),
    (&["powershell", "windows powershell"], "Windows PowerShell"),
    (
        &["cmd", "command prompt", "windows command processor"],
        "Command Prompt",
    ),
    (&["notepad"], "Notepad"),
    (&["notepad++"], "Notepad++"),
    (&["winword", "microsoft word"], "Microsoft Word"),
    (&["excel", "microsoft excel"], "Microsoft Excel"),
    (
        &["powerpnt", "microsoft powerpoint"],
        "Microsoft PowerPoint",
    ),
    (&["olk", "outlook", "microsoft outlook"], "Outlook"),
    (&["ms-teams", "teams", "microsoft teams"], "Microsoft Teams"),
    (&["onenote", "microsoft onenote"], "OneNote"),
    (&["slack"], "Slack"),
    (&["discord"], "Discord"),
    (&["whatsapp", "whatsapp.root"], "WhatsApp"),
    (&["telegram", "telegram desktop"], "Telegram"),
    (&["obsidian"], "Obsidian"),
    (&["notion"], "Notion"),
    (&["spotify"], "Spotify"),
    (
        &["explorer", "windows explorer", "file explorer"],
        "File Explorer",
    ),
    (
        &["mstsc", "remote desktop connection", "remote desktop"],
        "Remote Desktop",
    ),
];

/// Version-info strings that name Windows itself or a host process, not the app.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const GENERIC_DESCRIPTIONS: &[&str] = &[
    "application frame host",
    "runtime broker",
    "windows host process (rundll32)",
    "host process for windows services",
    "microsoft® windows® operating system",
    "microsoft windows operating system",
];

/// The product one of whose known names satisfies `matches`.
pub(crate) fn product_where(matches: impl Fn(&str) -> bool) -> Option<&'static str> {
    KNOWN
        .iter()
        .find(|(aliases, _)| aliases.iter().any(|alias| matches(alias)))
        .map(|(_, display)| *display)
}

fn known(name: &str) -> Option<&'static str> {
    let lower = name.trim().to_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    product_where(|alias| alias == stem)
}

/// The product name for an app name or process stem; unknown names are kept.
pub(crate) fn normalize(name: &str) -> String {
    known(name).map_or_else(|| name.to_string(), str::to_string)
}

/// A version-info string fit to show as an app name.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn usable_description(value: &str) -> Option<String> {
    let value = value.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    (!value.is_empty()
        && value.chars().count() <= 64
        && !value.contains(['\\', '/'])
        && !value.chars().any(char::is_control)
        && !GENERIC_DESCRIPTIONS.contains(&value.to_lowercase().as_str()))
    .then(|| value.to_string())
}

/// The name of the Windows app running `process_path`. `reported` is what the
/// OS query already returned: a version-info description, the raw stem, or "".
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn for_windows_process(reported: &str, process_path: &str) -> String {
    let file = process_path.rsplit(['/', '\\']).next().unwrap_or_default();
    let stem = match file.rsplit_once('.') {
        Some((stem, extension)) if extension.eq_ignore_ascii_case("exe") => stem,
        _ => file,
    }
    .trim();
    if let Some(display) = known(stem).or_else(|| known(reported)) {
        return display.to_string();
    }
    if let Some(description) = usable_description(reported).filter(|name| name != stem) {
        return description;
    }
    if let Some(description) = file_description(process_path) {
        return normalize(&description);
    }
    if stem.is_empty() {
        return reported.to_string();
    }
    let mut chars = stem.chars();
    match chars.next() {
        // Only an all-lowercase stem needs a capital; "iTerm" stays as spelled.
        Some(first) if !stem.chars().any(char::is_uppercase) => {
            first.to_uppercase().chain(chars).collect()
        }
        _ => stem.to_string(),
    }
}

/// The front window's app name as a take records it. Every place that names the
/// front app goes through here so take, paste check and learned tone agree.
pub(crate) fn window_name(reported: String, process_path: &std::path::Path) -> String {
    #[cfg(target_os = "windows")]
    {
        for_windows_process(&reported, &process_path.to_string_lossy())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = process_path;
        reported
    }
}

#[cfg(not(target_os = "windows"))]
#[cfg_attr(not(test), allow(dead_code))]
fn file_description(_process_path: &str) -> Option<String> {
    None
}

/// `FileDescription`, else `ProductName`, from the executable's version info.
/// Local drive paths only, so naming an app never reaches a network share.
#[cfg(target_os = "windows")]
fn file_description(process_path: &str) -> Option<String> {
    use std::ffi::c_void;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };

    if !crate::pill::icons::is_local_windows_icon_path(process_path) {
        return None;
    }
    let wide = |value: &str| -> Vec<u16> { value.encode_utf16().chain(Some(0)).collect() };
    let path = wide(process_path);
    // SAFETY: `path` is NUL-terminated and outlives both calls; `data` is sized
    // by the first call and outlives every pointer VerQueryValueW returns.
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(path.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(path.as_ptr()), None, size, data.as_mut_ptr().cast()).ok()?;

        // A value's address and length (bytes for Translation, UTF-16 units
        // for strings).
        let query = |key: &str| -> Option<(*const c_void, usize)> {
            let key = wide(key);
            let mut value: *mut c_void = std::ptr::null_mut();
            let mut len = 0u32;
            let found = VerQueryValueW(
                data.as_ptr().cast(),
                PCWSTR(key.as_ptr()),
                &mut value,
                &mut len,
            );
            (found.as_bool() && !value.is_null() && len > 0)
                .then(|| (value.cast_const(), len as usize))
        };

        let (translation, bytes) = query(r"\VarFileInfo\Translation")?;
        if bytes < 4 {
            return None;
        }
        let pair = translation.cast::<u16>();
        let language = pair.read_unaligned();
        let code_page = pair.add(1).read_unaligned();
        ["FileDescription", "ProductName"]
            .into_iter()
            .find_map(|field| {
                let (value, units) = query(&format!(
                    r"\StringFileInfo\{language:04x}{code_page:04x}\{field}"
                ))?;
                let text = std::slice::from_raw_parts(value.cast::<u16>(), units);
                usable_description(&String::from_utf16_lossy(text))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codenames_become_product_names_regardless_of_case_and_extension() {
        for (raw, name) in [
            ("msedge", "Microsoft Edge"),
            ("MSEDGE.EXE", "Microsoft Edge"),
            ("olk", "Outlook"),
            ("WINWORD", "Microsoft Word"),
            ("WindowsTerminal", "Windows Terminal"),
            ("Code - Insiders", "VS Code Insiders"),
            ("notepad++", "Notepad++"),
            ("ms-teams", "Microsoft Teams"),
        ] {
            assert_eq!(normalize(raw), name, "{raw}");
        }
        assert_eq!(normalize("Some App"), "Some App");
    }

    #[test]
    fn every_alias_still_matches_app_rules_written_for_the_product_name_or_stem() {
        for (aliases, display) in KNOWN {
            for alias in *aliases {
                assert!(
                    crate::writing::app_rules::same_app_identity(alias, display),
                    "{alias} must stay the same app as {display}"
                );
            }
        }
    }

    #[test]
    fn press_enter_for_one_powershell_never_covers_the_other() {
        use crate::writing::{AppFormattingRule, ContextHint, WritingSettings};
        let take = |path: &str| ContextHint {
            app_name: Some(for_windows_process("", path)),
            process_path: Some(path.into()),
            ..Default::default()
        };
        let seven = take(r"C:\Program Files\PowerShell\7\pwsh.exe");
        let windows = take(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
        assert_ne!(seven.app_name, windows.app_name);
        for (target, allowed, refused) in [
            ("pwsh", &seven, &windows),
            ("PowerShell 7", &seven, &windows),
            ("powershell", &windows, &seven),
            ("Windows PowerShell", &windows, &seven),
        ] {
            let rule: AppFormattingRule = serde_json::from_value(serde_json::json!({
                "app_name": target, "preset": "Message", "press_enter": true
            }))
            .unwrap();
            let settings = WritingSettings {
                app_formatting_rules: vec![rule],
                ..Default::default()
            };
            let enters = |app| crate::insertion::send::app_wants_enter(&settings, Some(app));
            assert!(enters(allowed), "{target}");
            assert!(!enters(refused), "{target}");
        }
    }

    #[test]
    fn a_process_is_named_by_stem_then_description_then_capitalized_stem() {
        let edge = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";
        assert_eq!(for_windows_process("msedge", edge), "Microsoft Edge");
        assert_eq!(
            for_windows_process("Acme Studio Pro", r"C:\Acme\asp.exe"),
            "Acme Studio Pro"
        );
        assert_eq!(
            for_windows_process("acmetool", r"C:\Acme\acmetool.exe"),
            "Acmetool"
        );
        assert_eq!(for_windows_process("", r"C:\Acme\myTool.EXE"), "myTool");
    }

    #[test]
    fn descriptions_that_are_stubs_or_paths_are_rejected() {
        for value in [
            "",
            "Application Frame Host",
            "Microsoft® Windows® Operating System",
            r"C:\Users\someone\app.exe",
        ] {
            assert_eq!(usable_description(value), None, "{value}");
        }
        assert_eq!(usable_description("Notepad\0").as_deref(), Some("Notepad"));
    }
}
