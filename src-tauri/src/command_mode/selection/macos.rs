use super::*;
use crate::command_mode::{
    selection::policy::{
        classify, is_embedded_terminal_label, is_embedded_terminal_structural, Content,
    },
    Reason,
};

pub(crate) type Field = Target;
fn reason(status: Status) -> Reason {
    match status {
        Status::Secure | Status::Denied => Reason::SecureOrUnsupported,
        Status::TargetChanged => Reason::FocusChanged,
        Status::Timeout => Reason::Timeout,
        _ => Reason::Unknown,
    }
}
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementIsAttributeSettable(element: Ref, name: Ref, settable: *mut u8) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(value: Ref) -> isize;
    fn CFArrayGetValueAtIndex(value: Ref, index: isize) -> Ref;
}

const MAX_DESCRIPTOR_UNITS: usize = 256;
const MAX_ANCESTOR_DEPTH: usize = 12;

fn cf_string_bounded(value: Ref) -> Option<String> {
    if value.is_null() {
        return None;
    }
    // SAFETY: CF type is checked before calling CFString APIs.
    unsafe {
        if CFGetTypeID(value) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(value);
        if len <= 0 {
            return None;
        }
        let take = (len as usize).min(MAX_DESCRIPTOR_UNITS);
        let mut units = vec![0u16; take];
        CFStringGetCharacters(
            value,
            Range {
                location: 0,
                length: take as isize,
            },
            units.as_mut_ptr(),
        );
        decode_bounded(&units).ok()
    }
}

fn value_matches_structural_terminal(value: &Owned) -> bool {
    if let Some(s) = cf_string_bounded(value.0) {
        return is_embedded_terminal_structural(&s);
    }
    // AXDOMClassList is typically a CFArray of CFString class names.
    // SAFETY: CF type is checked before inspecting array entries.
    unsafe {
        if CFGetTypeID(value.0) == CFArrayGetTypeID() {
            let count = CFArrayGetCount(value.0).clamp(0, 32);
            for i in 0..count {
                let item = CFArrayGetValueAtIndex(value.0, i);
                if cf_string_bounded(item).is_some_and(|s| is_embedded_terminal_structural(&s)) {
                    return true;
                }
            }
        }
    }
    false
}

/// Refuse integrated/browser terminals embedded inside allowlisted host apps
/// (e.g., VS Code xterm.js, Zed terminal, web terminals) before any text IPC.
fn reject_embedded_terminal(budget: &Budget<'_>, focused: &Owned) -> Result<(), Reason> {
    let mut current: Option<Owned> = None;
    for depth in 0..=MAX_ANCESTOR_DEPTH {
        let node = current.as_ref().unwrap_or(focused);
        if depth > 0 {
            if let Ok(role) = budget.attribute(node, c"AXRole") {
                if role.is_string(c"AXWindow").unwrap_or(false)
                    || role.is_string(c"AXApplication").unwrap_or(false)
                {
                    break;
                }
            }
        }
        for attr in [
            c"AXRoleDescription",
            c"AXSubrole",
            c"AXIdentifier",
            c"AXDOMClassList",
        ] {
            match budget.attribute(node, attr) {
                Ok(val) if value_matches_structural_terminal(&val) => {
                    return Err(Reason::SecureOrUnsupported);
                }
                Ok(_) | Err(Status::Unsupported) => {}
                Err(status) => return Err(reason(status)),
            }
        }
        if depth <= 1 {
            match budget.attribute(node, c"AXDescription") {
                Ok(val)
                    if cf_string_bounded(val.0).is_some_and(|s| is_embedded_terminal_label(&s)) =>
                {
                    return Err(Reason::SecureOrUnsupported);
                }
                Ok(_) | Err(Status::Unsupported) => {}
                Err(status) => return Err(reason(status)),
            }
        }
        match budget.attribute(node, c"AXParent") {
            Ok(parent) => current = Some(parent),
            Err(Status::Unsupported) => break,
            Err(status) => return Err(reason(status)),
        }
    }
    Ok(())
}

pub(crate) fn read(
    deadline: Instant,
    expected: Option<&Field>,
) -> Result<(Field, Content), Reason> {
    let budget = Budget {
        deadline,
        cancelled: &AtomicBool::new(false),
    };
    let target = snapshot(&budget).map_err(reason)?;
    if let Some(old) = expected {
        if old.pid != target.pid
            || !old.window.equals(&target.window)
            || !old.element.equals(&target.element)
        {
            return Err(Reason::FocusChanged);
        }
        if old.range != target.range {
            return Err(Reason::SelectionChanged);
        }
    }
    let element = &target.element;
    reject_embedded_terminal(&budget, element)?;
    let value = Owned::string(c"AXValue").map_err(reason)?;
    let mut editable = 0;
    // SAFETY: retained AX object, CFString and live Boolean output.
    budget
        .ipc(element, || unsafe {
            AXUIElementIsAttributeSettable(element.0, value.0, &mut editable)
        })
        .map_err(reason)?;
    let ranges = budget
        .attribute(element, c"AXSelectedTextRanges")
        .map_err(reason)?;
    let single = budget
        .attribute(element, c"AXSelectedTextRange")
        .map_err(reason)?;
    // SAFETY: inspect the sole retained array entry only after checking type and count.
    unsafe {
        if CFGetTypeID(ranges.0) != CFArrayGetTypeID()
            || CFArrayGetCount(ranges.0) != 1
            || CFEqual(CFArrayGetValueAtIndex(ranges.0, 0), single.0) == 0
        {
            return Err(Reason::Unknown);
        }
    }
    let content = classify(
        false,
        editable != 0,
        1,
        usize::try_from(target.range.length).ok(),
        || budget.text(element, target.range).map_err(reason),
    )?;
    recheck(&target, &budget).map_err(reason)?;
    Ok((target, content))
}
