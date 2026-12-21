#[cfg(target_os = "windows")]
use super::failed;

/// Only a posted paste counts: a paste left on the clipboard, refused or held
/// at the key landed nothing.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(super) fn pasted(
    outcome: &Result<crate::commands::text::PasteOutcome, crate::recording::queue::HeldReason>,
) -> bool {
    matches!(outcome, Ok(crate::commands::text::PasteOutcome::Pasted))
}

/// The product's clipboard paste into the focused field, then its clipboard
/// restore, which a process about to exit must wait for. Returns whether the
/// paste posted.
#[cfg(target_os = "windows")]
pub(super) async fn deliver(text: String) -> Result<Option<bool>, String> {
    use crate::recording::queue::Commit;
    let outcome = tokio::task::spawn_blocking(move || {
        let outcome = crate::commands::text::paste_without_app(text, &|| Commit::Paste);
        crate::commands::text::wait_for_clipboard_restore();
        outcome
    })
    .await
    .map_err(failed("paste"))?
    .map_err(failed("paste"))?;
    Ok(Some(pasted(&outcome)))
}

/// Only Windows pastes: macOS leaves a paste with no app on the clipboard.
#[cfg(not(target_os = "windows"))]
pub(super) async fn deliver(_: String) -> Result<Option<bool>, String> {
    Ok(None)
}
