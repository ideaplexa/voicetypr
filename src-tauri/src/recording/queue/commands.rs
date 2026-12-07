//! The pill's actions on one take: cancel a row, paste or close a held take.
use tauri::AppHandle;

/// A row's ×: cancels that take only. The newest take takes the ordinary cancel.
#[tauri::command]
pub async fn cancel_dictation_take(app: AppHandle, generation: u64) -> Result<(), String> {
    if !crate::commands::audio::recording_generation_is_stale(generation) {
        return crate::commands::audio::cancel_recording(app).await;
    }
    super::cancel(&app, generation);
    Ok(())
}

/// Paste here: a held take's text goes to whatever is focused now, through the
/// ordinary insertion path. Kept for another try if the insertion fails.
#[tauri::command]
pub async fn paste_held_dictation(app: AppHandle, generation: u64) -> Result<(), String> {
    let Some(held) = super::take_held_entry(generation) else {
        return Err("Nothing to paste".into());
    };
    let text = held.text.clone();
    match crate::commands::text::insert_text(app, text).await {
        Ok(()) => Ok(()),
        Err(error) => {
            super::restore_held(generation, held);
            Err(error)
        }
    }
}

/// The held card's ×: the text is dropped (History still has it).
#[tauri::command]
pub async fn dismiss_held_dictation(generation: u64) {
    super::take_held(generation);
}
