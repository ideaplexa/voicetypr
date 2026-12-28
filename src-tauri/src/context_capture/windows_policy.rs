//! Pure Windows process-name policy and bounded text helpers for context capture.
//! Compiled on all platforms so policy and truncation rules stay unit-tested everywhere.
use super::Status;
use crate::ai::context_reference::ContextReference;

/// Classify a Windows process image path for surrounding-text capture.
/// Unknown or lookalike executables fail closed with `Status::Denied`.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn windows_app_policy(process_path: &str) -> Result<(), Status> {
    let Some(file_name) = process_path.rsplit(['/', '\\']).next() else {
        return Err(Status::Denied);
    };
    if file_name.is_empty() {
        return Err(Status::Denied);
    }
    let lower = file_name.to_ascii_lowercase();
    let (stem, has_exe) = match lower.strip_suffix(".exe") {
        Some(stem) => (stem, true),
        None => (lower.as_str(), false),
    };
    match stem {
        "1password" | "bitwarden" | "keepass" | "keepassxc" | "dashlane" | "lastpass"
        | "enpass" | "roboform" => Err(Status::Secure),
        "windowsterminal" | "cmd" | "powershell" | "pwsh" | "conhost" | "mintty"
        | "wezterm-gui" | "alacritty" | "kitty" | "hyper" | "wt" => Err(Status::Unsupported),
        "notepad" | "wordpad" | "winword" | "outlook" | "olk" | "chrome" | "firefox" | "msedge"
        | "brave" | "vivaldi" | "opera" | "zen" | "arc" | "slack" | "discord" | "teams"
        | "ms-teams" | "whatsapp" | "telegram" | "code" | "code - insiders" | "cursor"
        | "windsurf" | "zed" | "sublime_text" | "idea64" | "rustrover64" | "webstorm64"
        | "pycharm64" | "clion64" | "obsidian" | "notion" | "claude" | "chatgpt" | "codex"
            if has_exe =>
        {
            Ok(())
        }
        _ => Err(Status::Denied),
    }
}

/// Decode UTF-16 text from a bounded UIA read, discarding only a dangling
/// surrogate split at either boundary (never inventing replacement characters).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn decode_utf16_bounded(units: &[u16]) -> Option<String> {
    let start = usize::from(units.first().is_some_and(|v| (0xdc00..=0xdfff).contains(v)));
    let end =
        units.len() - usize::from(units.last().is_some_and(|v| (0xd800..=0xdbff).contains(v)));
    String::from_utf16(&units[start.min(end)..end]).ok()
}

/// Reject over-limit window titles instead of truncating them into a different
/// project match, then decode the bounded UTF-16 units. The title stays in memory.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn decode_window_title(units: &[u16], max_chars: usize) -> Option<String> {
    if units.len() > max_chars {
        return None;
    }
    decode_utf16_bounded(units)
}

/// Build a bounded surrounding-text reference for Polish.
/// Returns `None` when both channels are empty; otherwise returns the bounded
/// reference and whether either channel was truncated by the character or byte cap.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn extract_before_and_selection(
    before_text: &str,
    selection_text: &str,
    local: bool,
) -> Option<(ContextReference, bool)> {
    if before_text.is_empty() && selection_text.is_empty() {
        return None;
    }
    let reference = ContextReference::bounded(before_text, selection_text, local);
    let partial = reference.before_cursor.len() < before_text.len()
        || reference.selection.len() < selection_text.len();
    Some((reference, partial))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_managers_are_rejected_as_secure() {
        for path in [
            r"C:\Program Files\1Password\app\8\1password.exe",
            r"C:\Users\u\AppData\Local\Programs\Bitwarden\Bitwarden.exe",
            r"C:\Program Files\KeePass Password Safe 2\KeePass.exe",
            r"C:\Program Files\KeePassXC\KeePassXC.exe",
            r"C:\Program Files\Dashlane\Dashlane.exe",
            r"C:\Program Files\LastPass\LastPass.exe",
            r"C:\Program Files\Enpass\Enpass.exe",
            r"C:\Program Files\Siber Systems\AI RoboForm\RoboForm.exe",
        ] {
            assert_eq!(windows_app_policy(path), Err(Status::Secure), "{path}");
        }
    }

    #[test]
    fn standalone_terminals_are_rejected_as_unsupported() {
        for path in [
            r"C:\Program Files\WindowsApps\Microsoft.WindowsTerminal\WindowsTerminal.exe",
            r"C:\Windows\System32\cmd.exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            r"C:\Program Files\PowerShell\7\pwsh.exe",
            r"C:\Windows\System32\conhost.exe",
            r"C:\Program Files\Git\usr\bin\mintty.exe",
            r"C:\Program Files\WezTerm\wezterm-gui.exe",
            r"C:\Program Files\Alacritty\alacritty.exe",
            r"C:\Users\u\kitty.exe",
            r"C:\Users\u\Hyper.exe",
            r"C:\Users\u\AppData\Local\Microsoft\WindowsApps\wt.exe",
        ] {
            assert_eq!(windows_app_policy(path), Err(Status::Unsupported), "{path}");
        }
    }

    #[test]
    fn allowed_productivity_editor_browser_messaging_and_ai_apps_pass() {
        for path in [
            r"C:\Windows\System32\notepad.exe",
            r"C:\Program Files\Windows NT\Accessories\wordpad.exe",
            r"C:\Program Files\Microsoft Office\root\Office16\WINWORD.EXE",
            r"C:\Program Files\Microsoft Office\root\Office16\OUTLOOK.EXE",
            r"C:\Program Files\WindowsApps\olk.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files\Mozilla Firefox\firefox.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
            r"C:\Program Files\Vivaldi\Application\vivaldi.exe",
            r"C:\Program Files\Opera\opera.exe",
            r"C:\Program Files\Zen Browser\zen.exe",
            r"C:\Users\u\AppData\Local\Arc\arc.exe",
            r"C:\Users\u\AppData\Local\slack\Slack.exe",
            r"C:\Users\u\AppData\Local\Discord\Discord.exe",
            r"C:\Users\u\Teams.exe",
            r"C:\Program Files\WindowsApps\ms-teams.exe",
            r"C:\Users\u\WhatsApp.exe",
            r"C:\Users\u\Telegram.exe",
            r"C:\Users\u\AppData\Local\Programs\Microsoft VS Code\Code.exe",
            r"C:/Users/u/AppData/Local/Programs/Microsoft VS Code Insiders/Code - Insiders.exe",
            r"C:\Users\u\AppData\Local\Programs\cursor\Cursor.exe",
            r"C:\Users\u\Windsurf.exe",
            r"C:\Users\u\Zed.exe",
            r"C:\Program Files\Sublime Text\sublime_text.exe",
            r"C:\Program Files\JetBrains\IntelliJ IDEA\bin\idea64.exe",
            r"C:\Program Files\JetBrains\RustRover\bin\rustrover64.exe",
            r"C:\Program Files\JetBrains\WebStorm\bin\webstorm64.exe",
            r"C:\Program Files\JetBrains\PyCharm\bin\pycharm64.exe",
            r"C:\Program Files\JetBrains\CLion\bin\clion64.exe",
            r"C:\Users\u\AppData\Local\Obsidian\Obsidian.exe",
            r"C:\Users\u\AppData\Local\Programs\Notion\Notion.exe",
            r"C:\Users\u\AppData\Local\AnthropicClaude\Claude.exe",
            r"C:\Users\u\ChatGPT.exe",
            r"C:\Users\u\Codex.exe",
        ] {
            assert_eq!(windows_app_policy(path), Ok(()), "{path}");
        }
    }

    #[test]
    fn unknown_and_lookalike_executables_fail_closed() {
        for path in [
            "",
            r"C:\Program Files\Chrome\",
            r"C:\evil\chrome",
            "notepad",
            "evil-chrome.exe",
            "notepad2.exe",
            r"C:\evil\chrome.exe.bak",
            r"C:\evil\chrome.dll",
            r"C:\evil\code.txt",
            r"C:\Program Files\Unknown\app.exe",
            "notepad.exe ",
        ] {
            assert_eq!(windows_app_policy(path), Err(Status::Denied), "{path:?}");
        }
    }

    #[test]
    fn extract_before_and_selection_rejects_empty_and_bounds_local_vs_cloud() {
        assert!(extract_before_and_selection("", "", false).is_none());
        assert!(extract_before_and_selection("", "", true).is_none());

        let (small, partial) = extract_before_and_selection("hello ", "world", true).unwrap();
        assert!(!partial);
        assert_eq!(small.before_cursor, "hello ");
        assert_eq!(small.selection, "world");

        let long_before = format!("{}tail", "a".repeat(1_200));
        let long_selection = format!("head{}", "b".repeat(1_200));

        let (local_ref, local_partial) =
            extract_before_and_selection(&long_before, &long_selection, true).unwrap();
        assert!(local_partial);
        assert_eq!(local_ref.before_cursor.chars().count(), 256);
        assert_eq!(local_ref.selection.chars().count(), 256);
        assert!(local_ref.before_cursor.ends_with("tail"));
        assert!(local_ref.selection.starts_with("head"));

        let (cloud_ref, cloud_partial) =
            extract_before_and_selection(&long_before, &long_selection, false).unwrap();
        assert!(cloud_partial);
        assert_eq!(cloud_ref.before_cursor.chars().count(), 1_000);
        assert_eq!(cloud_ref.selection.chars().count(), 1_000);
        assert!(cloud_ref.before_cursor.ends_with("tail"));
        assert!(cloud_ref.selection.starts_with("head"));

        let exact_local = "c".repeat(256);
        let (exact_ref, exact_partial) =
            extract_before_and_selection(&exact_local, "", true).unwrap();
        assert!(!exact_partial);
        assert_eq!(exact_ref.before_cursor.chars().count(), 256);
        assert!(exact_ref.selection.is_empty());
    }

    #[test]
    fn decode_utf16_bounded_discards_only_boundary_surrogates() {
        let mut units = vec![0xdc00]; // dangling leading low surrogate
        units.extend("hi".encode_utf16());
        units.push(0xd83d); // dangling trailing high surrogate
        assert_eq!(decode_utf16_bounded(&units).as_deref(), Some("hi"));

        // Interior unpaired surrogate must fail instead of manufacturing U+FFFD.
        assert_eq!(decode_utf16_bounded(&[0x0061, 0xd83d, 0x0062]), None);
    }

    #[test]
    fn window_titles_are_bounded_before_decoding() {
        let title: Vec<u16> = "My Project".encode_utf16().collect();
        assert_eq!(
            decode_window_title(&title, 10).as_deref(),
            Some("My Project")
        );
        assert_eq!(decode_window_title(&title, 9), None);
        assert_eq!(decode_window_title(&[0x0061, 0xd83d, 0x0062], 10), None);
    }
}
