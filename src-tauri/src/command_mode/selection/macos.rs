use super::*;
use crate::command_mode::{
    selection::policy::{classify, Content},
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
