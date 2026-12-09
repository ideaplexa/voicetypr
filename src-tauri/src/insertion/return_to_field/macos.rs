//! The captured field through Accessibility. AX calls are safe off the main
//! thread; nothing here activates an app through AppKit or reads a field's text.
use super::{FieldNow, Snapshot, Write};
use std::ffi::{c_char, c_void, CStr};
use std::ptr;
use std::thread;
use std::time::Duration;

type Ref = *const c_void;

const INVALID_ELEMENT: i32 = -25202;
const CANNOT_COMPLETE: i32 = -25204;
const ATTRIBUTE_UNSUPPORTED: i32 = -25205;
const NO_VALUE: i32 = -25212;
/// Each AX call to another app waits at most this long (a hung app).
const TIMEOUT: f32 = 0.25;
/// The system-wide element's timeout, as `leading_space` sets it.
const SYSTEM_TIMEOUT: f32 = 0.120;
const UTF8: u32 = 0x0800_0100;
const CF_INDEX: isize = 14;
const AX_RANGE: u32 = 4;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Range {
    location: isize,
    length: isize,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateSystemWide() -> Ref;
    fn AXUIElementCreateApplication(pid: i32) -> Ref;
    fn AXUIElementGetPid(element: Ref, pid: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(element: Ref, timeout: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: Ref, attribute: Ref, value: *mut Ref) -> i32;
    fn AXUIElementCopyParameterizedAttributeValue(
        element: Ref,
        attribute: Ref,
        parameter: Ref,
        value: *mut Ref,
    ) -> i32;
    fn AXUIElementIsAttributeSettable(element: Ref, attribute: Ref, settable: *mut u8) -> i32;
    fn AXUIElementSetAttributeValue(element: Ref, attribute: Ref, value: Ref) -> i32;
    fn AXUIElementPerformAction(element: Ref, action: Ref) -> i32;
    fn AXValueCreate(kind: u32, value: *const c_void) -> Ref;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetType(value: Ref) -> u32;
    fn AXValueGetValue(value: Ref, kind: u32, output: *mut c_void) -> u8;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    #[allow(non_upper_case_globals)]
    static kCFBooleanTrue: Ref;
    fn CFRelease(value: Ref);
    fn CFEqual(a: Ref, b: Ref) -> u8;
    fn CFGetTypeID(value: Ref) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: Ref, kind: isize, value: *mut c_void) -> u8;
    fn CFStringCreateWithCString(allocator: Ref, value: *const c_char, encoding: u32) -> Ref;
    fn CFStringCreateWithBytes(
        allocator: Ref,
        bytes: *const u8,
        length: isize,
        encoding: u32,
        external: u8,
    ) -> Ref;
    fn CFStringGetLength(value: Ref) -> isize;
    fn CFStringGetCharacters(value: Ref, range: Range, buffer: *mut u16);
}

struct Owned(Ref);

impl Owned {
    fn new(value: Ref) -> Option<Self> {
        // Never `then_some`: it would build, and release, an Owned of null.
        if value.is_null() {
            None
        } else {
            Some(Self(value))
        }
    }

    fn string(value: &CStr) -> Option<Self> {
        // SAFETY: a valid NUL-terminated literal; Create returns ownership.
        Self::new(unsafe { CFStringCreateWithCString(ptr::null(), value.as_ptr(), UTF8) })
    }

    fn text(value: &str) -> Option<Self> {
        let length = isize::try_from(value.len()).ok()?;
        // SAFETY: the bytes are valid UTF-8 of that length; Create copies them.
        Self::new(unsafe { CFStringCreateWithBytes(ptr::null(), value.as_ptr(), length, UTF8, 0) })
    }

    fn attribute(&self, name: &CStr) -> Option<Self> {
        self.attribute_result(name).ok()
    }

    fn attribute_result(&self, name: &CStr) -> Result<Self, i32> {
        let name = Self::string(name).ok_or(CANNOT_COMPLETE)?;
        let mut value = ptr::null();
        // SAFETY: self is a live AX element and the output is initialized.
        let status = unsafe { AXUIElementCopyAttributeValue(self.0, name.0, &mut value) };
        let owned = Self::new(value);
        if status == 0 {
            owned.ok_or(NO_VALUE)
        } else {
            Err(status)
        }
    }

    fn set(&self, name: &CStr, value: Ref) -> i32 {
        let Some(name) = Self::string(name) else {
            return CANNOT_COMPLETE;
        };
        // SAFETY: self is a live AX element; value is a live CF object.
        unsafe { AXUIElementSetAttributeValue(self.0, name.0, value) }
    }

    fn set_true(&self, name: &CStr) {
        // SAFETY: kCFBooleanTrue is a constant CF object that is never released.
        let _ = self.set(name, unsafe { kCFBooleanTrue });
    }

    fn settable(&self, name: &CStr) -> bool {
        let Some(name) = Self::string(name) else {
            return false;
        };
        let mut settable = 0u8;
        // SAFETY: self is a live AX element and the output is initialized.
        unsafe {
            AXUIElementIsAttributeSettable(self.0, name.0, &mut settable) == 0 && settable != 0
        }
    }

    fn perform(&self, action: &CStr) {
        if let Some(action) = Self::string(action) {
            // SAFETY: self is a live AX element and action a live CFString.
            let _ = unsafe { AXUIElementPerformAction(self.0, action.0) };
        }
    }

    fn equals(&self, other: &Self) -> bool {
        // SAFETY: both are live CF objects; CFEqual accepts any CF type.
        unsafe { CFEqual(self.0, other.0) != 0 }
    }

    fn equals_string(&self, expected: &CStr) -> bool {
        Self::string(expected).is_some_and(|expected| self.equals(&expected))
    }

    fn timeout(&self, seconds: f32) {
        // SAFETY: self is a live AX element.
        let _ = unsafe { AXUIElementSetMessagingTimeout(self.0, seconds) };
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: every Owned holds one non-null Create/Copy reference.
        unsafe { CFRelease(self.0) };
    }
}

/// An AX element reference. CF retain and release are thread-safe and AX
/// calls work from any thread, so it may move between blocking tasks.
pub(super) struct Element(Owned);

// SAFETY: see above; the reference is only released once, on drop.
unsafe impl Send for Element {}
// SAFETY: every use is an AX IPC call, which is thread-safe.
unsafe impl Sync for Element {}

fn trusted() -> bool {
    // SAFETY: takes no arguments.
    unsafe { AXIsProcessTrusted() != 0 }
}

fn focused_now() -> Option<Owned> {
    // SAFETY: takes no arguments; Create returns ownership.
    let system = Owned::new(unsafe { AXUIElementCreateSystemWide() })?;
    system.timeout(SYSTEM_TIMEOUT);
    let element = system.attribute(c"AXFocusedUIElement")?;
    element.timeout(TIMEOUT);
    Some(element)
}

/// Whether the element is a password field. A field without a subrole is
/// an ordinary one; a subrole that cannot be read counts as a password field.
fn secure(element: &Owned) -> bool {
    match element.attribute_result(c"AXSubrole") {
        Ok(subrole) => subrole.equals_string(c"AXSecureTextField"),
        Err(ATTRIBUTE_UNSUPPORTED | NO_VALUE) => false,
        Err(_) => true,
    }
}

/// The focused element, and whether it is a password field.
pub(super) fn focused() -> Option<(Element, bool)> {
    if !trusted() {
        return None;
    }
    let element = focused_now()?;
    let secure = secure(&element);
    Some((Element(element), secure))
}

fn is_focused(element: &Element) -> Option<bool> {
    if !trusted() {
        return None;
    }
    Some(focused_now()?.equals(&element.0))
}

pub(super) fn state(element: &Element) -> FieldNow {
    match element.0.attribute_result(c"AXRole") {
        Err(INVALID_ELEMENT) => return FieldNow::Gone,
        Err(_) => return FieldNow::Unknown,
        Ok(_) => {}
    }
    if secure(&element.0) {
        return FieldNow::Secure;
    }
    match is_focused(element) {
        Some(true) => FieldNow::Focused,
        Some(false) => FieldNow::Elsewhere,
        None => FieldNow::Unknown,
    }
}

fn length(element: &Owned) -> Option<isize> {
    let value = element.attribute(c"AXNumberOfCharacters")?;
    let mut length = 0isize;
    // SAFETY: type-checked before reading the number as a CFIndex.
    unsafe {
        (CFGetTypeID(value.0) == CFNumberGetTypeID()
            && CFNumberGetValue(value.0, CF_INDEX, (&mut length as *mut isize).cast()) != 0)
            .then_some(length)
    }
}

fn selection(element: &Owned) -> Option<(isize, isize)> {
    let value = element.attribute(c"AXSelectedTextRange")?;
    let mut range = Range::default();
    // SAFETY: type-checked before reading the value as a CFRange.
    unsafe {
        (CFGetTypeID(value.0) == AXValueGetTypeID()
            && AXValueGetType(value.0) == AX_RANGE
            && AXValueGetValue(value.0, AX_RANGE, (&mut range as *mut Range).cast()) != 0)
            .then_some((range.location, range.length))
    }
}

fn snapshot(element: &Owned) -> Snapshot {
    Snapshot {
        length: length(element),
        selection: selection(element),
    }
}

/// The one character before the caret, for the leading space only, read
/// through a one-unit range: no more of the field's text is read, and it is
/// never kept or logged.
fn character_before(element: &Owned, caret: isize) -> Option<char> {
    let range = Range {
        location: caret - 1,
        length: 1,
    };
    // SAFETY: AXValueCreate copies the CFRange.
    let parameter =
        Owned::new(unsafe { AXValueCreate(AX_RANGE, (&range as *const Range).cast()) })?;
    let name = Owned::string(c"AXStringForRange")?;
    let mut value = ptr::null();
    // SAFETY: live element, attribute and parameter; the output is initialized.
    let status = unsafe {
        AXUIElementCopyParameterizedAttributeValue(element.0, name.0, parameter.0, &mut value)
    };
    let value = Owned::new(value)?;
    // SAFETY: type and length checked before reading exactly one UTF-16 unit.
    unsafe {
        if status != 0
            || CFGetTypeID(value.0) != CFStringGetTypeID()
            || CFStringGetLength(value.0) != 1
        {
            return None;
        }
        let mut unit = 0u16;
        CFStringGetCharacters(
            value.0,
            Range {
                location: 0,
                length: 1,
            },
            &mut unit,
        );
        char::from_u32(u32::from(unit))
    }
}

/// Write the text over the field's selection without moving focus (R3).
/// `commit` is the take's last check, right before the write.
pub(super) fn write(
    element: &Element,
    text: &str,
    commit: &dyn Fn() -> bool,
    uncommit: &dyn Fn(),
) -> Write {
    // SAFETY: takes no arguments.
    if !trusted() || unsafe { IsSecureEventInputEnabled() != 0 } {
        return Write::NotTried;
    }
    let field = &element.0;
    // Protection is read again at the write itself.
    if secure(field) || !field.settable(c"AXSelectedText") {
        return Write::NotTried;
    }
    let before = snapshot(field);
    if !before.readable() {
        return Write::NotTried; // It could never be confirmed.
    }
    let previous = before
        .selection
        .filter(|&(start, length)| start > 0 && length == 0)
        .and_then(|(start, _)| character_before(field, start));
    let text = crate::insertion::leading_space::after(previous, text.to_owned());
    let inserted = text.encode_utf16().count() as isize;
    let Some(value) = Owned::text(&text) else {
        return Write::NotTried;
    };
    if !commit() {
        return Write::Discarded;
    }
    match field.set(c"AXSelectedText", value.0) {
        0 => {}
        // A timed-out write may still land: never write it a second time.
        CANNOT_COMPLETE => return Write::Unconfirmed,
        // Refused outright: nothing was written, so the take can be cancelled again.
        _ => {
            uncommit();
            return Write::NotTried;
        }
    }
    for _ in 0..5 {
        thread::sleep(Duration::from_millis(20));
        if super::confirmed(before, snapshot(field), inserted) {
            return Write::Written;
        }
    }
    Write::Unconfirmed
}

/// Bring the field's app and window forward and focus the field (R2),
/// accepted only when the focused element reads back as this one.
pub(super) fn focus(element: &Element) -> bool {
    if !trusted() {
        return false;
    }
    let field = &element.0;
    let mut pid = 0i32;
    // SAFETY: a live element and an initialized output.
    if unsafe { AXUIElementGetPid(field.0, &mut pid) } != 0 {
        return false;
    }
    // SAFETY: Create returns ownership.
    let Some(app) = Owned::new(unsafe { AXUIElementCreateApplication(pid) }) else {
        return false;
    };
    app.timeout(TIMEOUT);
    app.set_true(c"AXFrontmost");
    if let Some(window) = field.attribute(c"AXWindow") {
        window.timeout(TIMEOUT);
        window.perform(c"AXRaise");
        window.set_true(c"AXMain");
    }
    field.set_true(c"AXFocused");
    for _ in 0..10 {
        if is_focused(element) == Some(true) {
            return true;
        }
        thread::sleep(Duration::from_millis(30));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An absent AX value leaves a null output: it must never be released.
    #[test]
    fn a_missing_ax_value_is_never_released() {
        assert!(Owned::new(ptr::null()).is_none());
    }
}
