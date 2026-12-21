//! Match configured `TermScope::Project` names against the pinned window's title
//! without retaining, serializing, or logging the raw window title.
use crate::writing::{vocabulary_scope, ContextHint, WritingSettings};
use tauri::AppHandle;

#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
pub(super) fn populate_hint_projects(
    app: &AppHandle,
    generation: u64,
    pid: u64,
    hint: &mut ContextHint,
    preloaded_settings: Option<&WritingSettings>,
) {
    if hint.window_title.is_some() {
        vocabulary_scope::populate_matched_projects(hint, preloaded_settings);
        return;
    }

    #[cfg(target_os = "macos")]
    {
        if crate::recording::headless::is(generation) || keytrigger::backend::secure_input_enabled()
        {
            return;
        }
        let owned;
        let settings = match preloaded_settings {
            Some(s) => s,
            None => match crate::writing::load_writing_settings(app) {
                Ok(s) => {
                    owned = s;
                    &owned
                }
                Err(_) => return,
            },
        };
        if !vocabulary_scope::has_enabled_project_terms(settings) {
            return;
        }
        let Ok(pid) = i32::try_from(pid) else {
            return;
        };
        let cancelled = super::session::cancellation_token(generation)
            .unwrap_or_else(|| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(40);
        // Raw AXTitle stays strictly inside this call and is dropped immediately after matching.
        if let Some(title) = super::macos::focused_window_title(pid, 512, deadline, &cancelled) {
            hint.matched_projects = vocabulary_scope::match_projects_in_title(&title, settings);
        }
    }
}
