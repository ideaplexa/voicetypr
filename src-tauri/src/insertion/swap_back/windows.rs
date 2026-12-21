//! Compiled inside return_to_field::windows to share the captured MTA element.
use super::*;
use crate::insertion::swap_back::{hash_utf16, MeasureMode, Snapshot};
use windows::Win32::UI::Accessibility::{
    IUIAutomationTextPattern, IUIAutomationValuePattern, TextPatternRangeEndpoint_End as END,
    TextPatternRangeEndpoint_Start as START, UIA_TextPatternId, UIA_ValuePatternId,
};

impl Element {
    pub(in crate::insertion) fn measure(
        &self,
        expected: Option<&str>,
        mode: MeasureMode,
    ) -> Option<Snapshot> {
        let (allow_selection, context_end) = match mode {
            MeasureMode::Collapsed => (false, None),
            MeasureMode::Replace { context_end } => (true, context_end),
        };
        let _apartment = Apartment::enter()?;
        // SAFETY: all UIA interfaces and BSTRs stay inside this MTA scope.
        // Reject truncated documents.
        unsafe {
            if self.element.CurrentIsPassword().ok()?.as_bool()
                || !self.element.CurrentHasKeyboardFocus().ok()?.as_bool()
            {
                return None;
            }
            // Some document viewers expose selection and text but no editing.
            let value: IUIAutomationValuePattern =
                self.element.GetCurrentPatternAs(UIA_ValuePatternId).ok()?;
            if value.CurrentIsReadOnly().ok()?.as_bool() {
                return None;
            }
            let pattern: IUIAutomationTextPattern =
                self.element.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
            let ranges = pattern.GetSelection().ok()?;
            if ranges.Length().ok()? != 1 {
                return None;
            }
            let selection = ranges.GetElement(0).ok()?;
            let collapsed = selection.CompareEndpoints(START, &selection, END).ok()? == 0;
            if !collapsed && (!allow_selection || expected.is_some()) {
                return None;
            }
            let doc = pattern.DocumentRange().ok()?;
            let doc_text = doc.GetText(65537).ok()?;
            let length = doc_text.len();
            if length > 65536 || context_end.is_some_and(|end| end > length) {
                return None;
            }
            doc.MoveEndpointByRange(END, &selection, START).ok()?;
            let prefix = doc.GetText(65537).ok()?;
            let caret = prefix.len();
            if caret > length
                || expected
                    .is_some_and(|s| !prefix.ends_with(&s.encode_utf16().collect::<Vec<_>>()))
            {
                return None;
            }
            let context_hash = if expected.is_none() {
                Some(hash_utf16(&doc_text))
            } else {
                None
            };
            Some(Snapshot {
                caret,
                length,
                context_hash,
            })
        }
    }
}
