use super::Reason;

pub(crate) const MAX: usize = 12_000;
#[derive(PartialEq, Eq)]
pub(crate) enum Content {
    Generate,
    Transform(String),
}
impl std::fmt::Debug for Content {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}
impl Content {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Generate => "generate",
            Self::Transform(_) => "selection",
        }
    }
    pub(crate) fn text(&self) -> Option<&str> {
        match self {
            Self::Generate => None,
            Self::Transform(s) => Some(s),
        }
    }
}

pub(crate) fn is_embedded_terminal_structural(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    ["xterm", "terminal", "vterm", "konsole", "iterm"]
        .iter()
        .any(|needle| lower.contains(needle))
}

pub(crate) fn is_embedded_terminal_label(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    lower == "terminal"
        || lower.starts_with("terminal ")
        || lower.contains("xterm")
        || lower.contains("terminal input")
        || lower.contains("integrated terminal")
        || lower.contains("shell input")
}

// A missing range or a failed read must never become an empty caret.
pub(crate) fn classify(
    secure: bool,
    editable: bool,
    count: usize,
    units: Option<usize>,
    read: impl FnOnce() -> Result<String, Reason>,
) -> Result<Content, Reason> {
    if secure {
        return Err(Reason::SecureOrUnsupported);
    }
    if !editable || count != 1 {
        return Err(Reason::Unknown);
    }
    match units.ok_or(Reason::Unknown)? {
        0 => Ok(Content::Generate),
        n if n > MAX => Err(Reason::TooLong),
        n => {
            let text = read()?;
            if text.encode_utf16().count() != n {
                return Err(Reason::Unknown);
            }
            Ok(Content::Transform(text))
        }
    }
}

pub(super) fn guard(
    secure: bool,
    unchanged_keys: bool,
    same_field: bool,
    same_selection: bool,
) -> Result<(), Reason> {
    if secure {
        return Err(Reason::SecureOrUnsupported);
    }
    if !same_field {
        return Err(Reason::FocusChanged);
    }
    if !unchanged_keys || !same_selection {
        return Err(Reason::SelectionChanged);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fail_closed_before_text_ipc() {
        for (secure, editable, count, len, reason) in [
            (true, true, 1, Some(3), Reason::SecureOrUnsupported),
            (false, false, 1, Some(0), Reason::Unknown),
            (false, true, 2, Some(0), Reason::Unknown),
            (false, true, 1, None, Reason::Unknown),
            (false, true, 1, Some(MAX + 1), Reason::TooLong),
        ] {
            assert_eq!(
                classify(secure, editable, count, len, || panic!()),
                Err(reason)
            );
        }
        assert_eq!(
            classify(false, true, 1, Some(0), || panic!()),
            Ok(Content::Generate)
        );
        assert_eq!(
            classify(false, true, 1, Some(2), || Ok("🌊".into()))
                .unwrap()
                .text(),
            Some("🌊")
        );
        assert!(classify(false, true, 1, Some(1), || Ok(String::new())).is_err());
        assert!(!format!("{:?}", Content::Transform("canary".into())).contains("canary"));
    }
    #[test]
    fn no_clipboard_on_drift() {
        let mut writes = 0;
        for args in [
            (true, true, true, true),
            (false, false, true, true),
            (false, true, false, true),
            (false, true, true, false),
        ] {
            let _ = guard(args.0, args.1, args.2, args.3).map(|_| writes += 1);
        }
        assert_eq!(writes, 0);
    }

    #[test]
    fn embedded_terminal_classifiers_reject_xterm_and_allow_regular_editors() {
        for structural in [
            "xterm-helper-textarea",
            "xterm-screen",
            "workbench.panel.terminal",
            "terminal-wrapper",
            "AXTerminal",
        ] {
            assert!(
                is_embedded_terminal_structural(structural),
                "expected structural terminal match: {structural}"
            );
        }
        for safe_structural in [
            "inputarea monaco-mouse-cursor-text",
            "AXTextArea",
            "editor-container",
            "RichEditD2DPT",
        ] {
            assert!(
                !is_embedded_terminal_structural(safe_structural),
                "unexpected structural terminal match: {safe_structural}"
            );
        }
        for label in [
            "Terminal",
            "Terminal 1, zsh",
            "Terminal 2, PowerShell",
            "Terminal input",
            "Integrated Terminal",
            "xterm input",
        ] {
            assert!(
                is_embedded_terminal_label(label),
                "expected label terminal match: {label}"
            );
        }
        for safe_label in [
            "Editor content;Press Alt+F1 for Accessibility Options.",
            "terminal.md, editor",
            "Notes",
            "Compose message",
        ] {
            assert!(
                !is_embedded_terminal_label(safe_label),
                "unexpected label terminal match: {safe_label}"
            );
        }
    }
}
