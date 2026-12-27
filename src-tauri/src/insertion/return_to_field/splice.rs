//! The decisions of a Windows straight write, kept free of UI Automation so
//! they run everywhere. UIA can only replace a field's whole value, so a write
//! goes ahead only when the value it leaves behind is known exactly. All text
//! is UTF-16 and lives only for the write: it is never logged or kept.

/// A longer value is never rewritten.
pub(crate) const MAX_VALUE: usize = 65_536;

/// What the field is, read at the write itself. A property that cannot be read
/// takes its unsafe value.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Facts<'a> {
    /// Still the captured element, in the captured process and window.
    pub(crate) same_field: bool,
    pub(crate) password: bool,
    pub(crate) read_only: bool,
    pub(crate) enabled: bool,
    /// UIA control type Edit (never Document, which holds rich content).
    pub(crate) edit_control: bool,
    pub(crate) framework: &'a str,
    pub(crate) class: &'a str,
    /// A Win32 edit window with ES_MULTILINE, or one whose style is unknown.
    pub(crate) multiline_window: bool,
}

impl Facts<'_> {
    fn win32(&self) -> bool {
        self.framework == "Win32" || self.framework == "WinForm"
    }

    /// A text box known to hold plain text only, so rewriting its value loses
    /// nothing. Web and Electron fields are not: an `<input>` looks the same
    /// as a rich `contenteditable` here, whose formatting a rewrite destroys.
    fn plain_text_box(&self) -> bool {
        match self.framework {
            "Win32" => self.class.eq_ignore_ascii_case("Edit"),
            "WinForm" => self.class.to_ascii_uppercase().contains(".EDIT."),
            "WPF" | "XAML" => self.class == "TextBox",
            _ => false,
        }
    }
}

/// The field's one selection as its TextPattern shows it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct View<'a> {
    pub(crate) document: &'a [u16],
    /// The document before the selection, and the selected text. None when
    /// there is not exactly one selection.
    pub(crate) selection: Option<(&'a [u16], &'a [u16])>,
}

/// The one value a write may set.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) value: Vec<u16>,
    /// Where the caret belongs afterwards, when it can be put there: setting a
    /// native text box's value moves it to the start.
    pub(crate) caret: Option<usize>,
}

/// The value that writes `text` over the field's selection, or None when that
/// cannot be done without risking what the field holds.
pub(crate) fn plan(
    facts: &Facts<'_>,
    value: &[u16],
    view: Option<View<'_>>,
    text: &str,
) -> Option<Plan> {
    if !facts.same_field
        || facts.password
        || facts.read_only
        || !facts.enabled
        || !facts.edit_control
        || (facts.win32() && facts.multiline_window)
        || value.len() > MAX_VALUE
        // Line breaks mean different things to different fields: paste them.
        || text.is_empty()
        || text.contains(['\r', '\n'])
    {
        return None;
    }
    let (start, end) = if value.is_empty() {
        // Content the value does not show (an embedded object) is not empty.
        if view.is_some_and(|view| !view.document.is_empty() && view.document != [u16::from(b'\n')])
        {
            return None;
        }
        (0, 0)
    } else {
        if !facts.plain_text_box() {
            return None;
        }
        // The selection's offsets mean nothing unless both reads agree.
        let view = view.filter(|view| view.document == value)?;
        let (prefix, selected) = view.selection?;
        let start = prefix.len();
        let end = start.checked_add(selected.len())?;
        if value.get(..start)? != prefix
            || value.get(start..end)? != selected
            || splits_pair(value, start)
            || splits_pair(value, end)
        {
            return None;
        }
        (start, end)
    };
    // The space a paste would get, from the one character before the caret.
    let previous = (start == end)
        .then(|| char::decode_utf16(value[..start].iter().copied()).last())
        .flatten()
        .and_then(Result::ok);
    let text = crate::insertion::leading_space::after(previous, text.to_owned());
    let mut next = value[..start].to_vec();
    next.extend(text.encode_utf16());
    let caret = next.len();
    next.extend_from_slice(&value[end..]);
    Some(Plan {
        value: next,
        caret: facts.plain_text_box().then_some(caret),
    })
}

fn splits_pair(value: &[u16], at: usize) -> bool {
    at > 0
        && value
            .get(at - 1)
            .is_some_and(|unit| (0xd800..0xdc00).contains(unit))
        && value
            .get(at)
            .is_some_and(|unit| (0xdc00..0xe000).contains(unit))
}

/// HRESULTs that say the field refused the value outright. Any other failure,
/// a timeout above all, may still land.
pub(crate) fn refused(code: u32) -> bool {
    matches!(
        code,
        0x8007_0005 // E_ACCESSDENIED: an elevated app
            | 0x8007_0057 // E_INVALIDARG
            | 0x8004_0200 // UIA_E_ELEMENTNOTENABLED
            | 0x8004_0204 // UIA_E_NOTSUPPORTED
            | 0x8013_1509 // UIA_E_INVALIDOPERATION
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The field reads back as planned.
    Written,
    /// Refused and unchanged: another route may still write the text.
    Untouched,
    /// It may be there: never write it again.
    Unconfirmed,
}

/// Judge a sent write. `failed` is the HRESULT of a failed call; `after` is
/// the value read back.
pub(crate) fn outcome(
    failed: Option<u32>,
    before: &[u16],
    planned: &[u16],
    after: Option<&[u16]>,
) -> Outcome {
    match after {
        Some(after) if after == planned => Outcome::Written,
        Some(after) if after == before && failed.is_some_and(refused) => Outcome::Untouched,
        _ => Outcome::Unconfirmed,
    }
}

#[cfg(test)]
#[path = "splice_tests.rs"]
mod tests;
