//! The pill's actions on one take: cancel a row, paste or close a held take.
use tauri::{AppHandle, Manager};

/// A row's ×: cancels that take only. The newest take takes the ordinary cancel.
#[tauri::command]
pub async fn cancel_dictation_take(app: AppHandle, generation: u64) -> Result<(), String> {
    if !crate::commands::audio::recording_generation_is_stale(generation) {
        return crate::commands::audio::cancel_recording(app).await;
    }
    if super::cancel(&app, generation) {
        Ok(())
    } else {
        Err("This dictation is already landing".into())
    }
}

/// Paste here: a held take's text goes to whatever is focused now, through the
/// ordinary insertion path. Kept, with its card, unless the paste was posted.
#[tauri::command]
pub async fn paste_held_dictation(app: AppHandle, generation: u64) -> Result<(), String> {
    let _delivery = app.state::<crate::AppState>().update_handoff.admit_work()?;
    let Some(held) = super::take_held_entry(generation) else {
        return Err("Nothing to paste".into());
    };
    let text = held.text.clone();
    match crate::commands::text::insert_text_posted(app, text).await {
        Ok(true) => Ok(()),
        Ok(false) => {
            super::restore_held(generation, held);
            Err("Not pasted; the text is on the clipboard".into())
        }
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
