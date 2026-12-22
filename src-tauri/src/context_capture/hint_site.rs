/// Publish ephemeral browser site evidence under the `pending_start` / Secure
/// Input publication lock, rejecting stale, stopped, cancelled, abandoned, or
/// Secure Input-protected takes.
fn publish_site_evidence(
    state: &crate::state::AppState,
    generation: u64,
    secure_input_on: impl FnOnce() -> bool,
    write: impl FnOnce() -> bool,
) -> bool {
    state
        .pending_start
        .with_active(state, generation, || {
            if secure_input_on()
                || crate::commands::audio::recording_generation_is_stale(generation)
                || crate::recording::take::abandoned(generation)
                || state.is_take_cancelled(generation)
            {
                return false;
            }
            write()
        })
        .unwrap_or(false)
}

#[cfg(test)]
pub(super) fn publish_site_category(
    state: &crate::state::AppState,
    generation: u64,
    site_category: Option<crate::writing::AppCategory>,
    secure_input_on: impl FnOnce() -> bool,
) -> bool {
    publish_site_evidence(state, generation, secure_input_on, || {
        crate::recording::queue::set_site_category(generation, site_category)
    })
}

pub(super) fn publish_browser_site(
    state: &crate::state::AppState,
    generation: u64,
    site: &crate::writing::browser_site::BrowserSite,
    secure_input_on: impl FnOnce() -> bool,
) -> bool {
    publish_site_evidence(state, generation, secure_input_on, || {
        crate::recording::queue::set_browser_site(generation, site)
    })
}
