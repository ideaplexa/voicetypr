//! Compiled inside return_to_field::macos so the AX ownership and type checks stay private.
use super::*;
use crate::insertion::swap_back::{Snapshot, SwapSkipped};

fn range_value(range: Range) -> Option<Owned> {
    // SAFETY: AXValueCreate copies the CFRange.
    Owned::new(unsafe { AXValueCreate(AX_RANGE, (&range as *const Range).cast()) })
}

impl Element {
    pub(in crate::insertion) fn swap_focused() -> Option<(Self, bool)> {
        if !trusted() {
            return None;
        }
        focused_at(0.025, 0.025)
    }
    pub(in crate::insertion) fn swap_is_focused(&self) -> Option<bool> {
        let (focused, protected) = Self::swap_focused()?;
        if protected {
            return None;
        }
        same_focus(self, focused.0)
    }
    fn matches_range(&self, start: isize, text: &str) -> Option<()> {
        let count = text.encode_utf16().count();
        if count == 0 || count > 65536 || start < 0 {
            return None;
        }
        let range = Range {
            location: start,
            length: count as isize,
        };
        let parameter = range_value(range)?;
        let name = Owned::string(c"AXStringForRange")?;
        let mut value = ptr::null();
        // SAFETY: retained AX references, initialized output, bounded exact range.
        let status = unsafe {
            AXUIElementCopyParameterizedAttributeValue(self.0 .0, name.0, parameter.0, &mut value)
        };
        let value = Owned::new(value)?;
        // SAFETY: check the returned type before comparing as a CFString.
        if status != 0
            || unsafe {
                CFGetTypeID(value.0) != CFStringGetTypeID()
                    || CFStringGetLength(value.0) != range.length
            }
        {
            return None;
        }
        value.equals(&Owned::text(text)?).then_some(())
    }

    pub(in crate::insertion) fn measure(&self, expected: Option<&str>) -> Option<Snapshot> {
        self.0.timeout(0.025);
        if secure(&self.0) {
            return None;
        }
        let (caret, 0) = selection(&self.0)? else {
            return None;
        };
        let length = length(&self.0)?;
        if caret < 0 || caret > length {
            return None;
        }
        if let Some(text) = expected {
            self.matches_range(caret - text.encode_utf16().count() as isize, text)?;
        }
        Some(Snapshot {
            caret: caret as usize,
            length: length as usize,
        })
    }

    pub(in crate::insertion) fn can_replace(&self) -> Option<bool> {
        let name = Owned::string(c"AXSelectedText")?;
        let mut flag = 0;
        // SAFETY: live element and attribute, initialized boolean output.
        match unsafe { AXUIElementIsAttributeSettable(self.0 .0, name.0, &mut flag) } {
            0 => Some(flag != 0),
            ATTRIBUTE_UNSUPPORTED => Some(false),
            _ => None,
        }
    }

    pub(in crate::insertion) fn replace(
        &self,
        before: Snapshot,
        inserted: &str,
        replacement: &str,
        current: &dyn Fn() -> Result<(), SwapSkipped>,
    ) -> Result<(), SwapSkipped> {
        use SwapSkipped::*;
        let n = inserted.encode_utf16().count();
        let range = Range {
            location: before.caret as isize,
            length: n as isize,
        };
        let parameter = range_value(range).ok_or(CantVerify)?;
        let text = Owned::text(replacement).ok_or(CantVerify)?;
        if !self.0.settable(c"AXSelectedTextRange")
            || self.measure(Some(inserted)) != before.plus(n)
        {
            return Err(CantVerify);
        }
        current()?;
        if self.0.set(c"AXSelectedTextRange", parameter.0) != 0 {
            return Err(UncertainWrite);
        }
        if secure(&self.0)
            || selection(&self.0) != Some((range.location, range.length))
            || self.matches_range(range.location, inserted).is_none()
        {
            return Err(UncertainWrite);
        }
        current().map_err(|_| UncertainWrite)?;
        if self.0.set(c"AXSelectedText", text.0) != 0 {
            return Err(UncertainWrite);
        }
        let expected = before
            .plus(replacement.encode_utf16().count())
            .ok_or(UncertainWrite)?;
        for _ in 0..5 {
            current().map_err(|_| UncertainWrite)?;
            if self.measure(Some(replacement)) == Some(expected) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(20));
        }
        Err(UncertainWrite)
    }
}
