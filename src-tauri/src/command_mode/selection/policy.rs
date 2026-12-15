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
}
