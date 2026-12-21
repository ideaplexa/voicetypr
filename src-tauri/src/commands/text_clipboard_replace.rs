use super::*;

pub(crate) fn replace_selection(
    app: &tauri::AppHandle,
    generation: u64,
    text: String,
    original_selection: Option<&str>,
    check: &dyn Fn() -> bool,
) -> bool {
    let Ok(_slot) = INSERTION.try_lock() else {
        return false;
    };
    let Ok(_lease) = app
        .state::<crate::AppState>()
        .update_handoff
        .admit_clipboard()
    else {
        return false;
    };
    let commit = || {
        if crate::recording::queue::commit_written(generation) {
            Commit::Paste
        } else {
            Commit::Cancelled
        }
    };
    matches!(
        insert_via_clipboard(
            (text, None),
            true,
            Some(app.clone()),
            InsertIntent::ReplaceSelection(check, original_selection),
            Some(generation),
            (SendRequest::Never, None, &|| {}),
            &commit
        ),
        Ok(Ok(PasteOutcome::Pasted))
    )
}
