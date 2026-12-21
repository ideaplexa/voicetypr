use crate::insertion::swap_back::{MeasureMode, Snapshot as SwapSnapshot};
pub(in crate::insertion) struct Element;
impl Element {
    pub(in crate::insertion) fn measure(
        &self,
        _: Option<&str>,
        mode: MeasureMode,
    ) -> Option<SwapSnapshot> {
        let _context_end = match mode {
            MeasureMode::Collapsed => None,
            MeasureMode::Replace { context_end } => context_end,
        };
        None
    }
}
pub(in crate::insertion) fn focused() -> Option<(Element, bool)> {
    None
}
pub(super) fn state(_: &Element) -> super::FieldNow {
    super::FieldNow::Unknown
}
pub(super) fn write(_: &Element, _: &str, _: &dyn Fn() -> bool, _: &dyn Fn()) -> super::Write {
    super::Write::NotTried
}
pub(super) fn focus(_: &Element) -> Option<super::Via> {
    None
}
pub(in crate::insertion) fn is_focused(_: &Element) -> Option<bool> {
    None
}
pub(super) fn observe_element(_: &Element) -> Option<super::ElementFocus> {
    None
}
