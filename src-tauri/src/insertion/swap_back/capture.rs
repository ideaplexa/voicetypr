use super::{
    focused, is_focused, secure, terminal, watcher_epoch, Candidate, CopyFallback, MeasureMode,
    SwapMode, SwapRecord, SwapSkipped,
};
use crate::insertion::voice_keys;
use crate::outcome::Changed;
use std::time::Instant;
use tauri::AppHandle;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoOrigin {
    Polish,
    InlineEdit,
}

/// The text the Undo shortcut puts back, and which edit it takes back.
#[derive(Clone, PartialEq, Eq)]
pub struct UndoPayload {
    pub text: String,
    pub origin: UndoOrigin,
}

impl std::fmt::Debug for UndoPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UndoPayload")
            .field("origin", &self.origin)
            .field("len", &self.text.len())
            .finish()
    }
}

impl UndoPayload {
    /// Rewrites the text as delivery rewrites the pasted one; the origin stays.
    pub(crate) fn map_text(mut self, f: impl FnOnce(String) -> String) -> Self {
        self.text = f(self.text);
        self
    }

    /// The pre-Polish text. A voice edit's deleted words are never a tone sample.
    pub(crate) fn polish_text(&self) -> Option<&str> {
        (self.origin == UndoOrigin::Polish).then_some(self.text.as_str())
    }
}

impl SwapMode {
    /// What a completed swap changed, taken from the receipt it consumed.
    pub(super) fn changed(self) -> Changed {
        match self {
            Self::SwapToReplacement(UndoOrigin::InlineEdit) => Changed::VoiceEditUndone,
            Self::SwapToReplacement(UndoOrigin::Polish) | Self::UndoOnly { .. } => {
                Changed::SwappedToUnpolished
            }
        }
    }
}

fn capture_record(
    app: &AppHandle,
    generation: u64,
    inserted: &str,
    replacement: &str,
    mode: SwapMode,
) -> (Option<SwapRecord>, SwapSkipped) {
    let mut reason = SwapSkipped::CantVerify;
    let record = (|| {
        let focus = voice_keys::frontmost()?;
        if terminal()? {
            reason = SwapSkipped::Terminal;
            return None;
        }
        let Some(watcher_epoch) = watcher_epoch(app) else {
            reason = SwapSkipped::NotWatching;
            return None;
        };
        let keys = keytrigger::text_key_downs();
        let (field, false) = focused()? else {
            return None;
        };
        let before = match mode {
            SwapMode::SwapToReplacement(_) => field.measure(None, MeasureMode::Collapsed),
            SwapMode::UndoOnly { .. } => {
                field.measure(None, MeasureMode::Replace { context_end: None })
            }
        }?;
        if is_focused(&field) != Some(true)
            || voice_keys::frontmost() != Some(focus.clone())
            || keytrigger::text_key_downs() != keys
        {
            return None;
        }
        Some(SwapRecord {
            generation,
            posted_at: Instant::now(),
            key_downs: keys,
            watcher_epoch,
            focus,
            field,
            before,
            pasted_utf16_len: inserted.encode_utf16().count(),
            inserted_text: inserted.into(),
            replacement_text: replacement.into(),
            is_terminal: false,
            mode,
        })
    })();
    (record, reason)
}

pub(crate) fn capture(
    app: &AppHandle,
    epoch: u64,
    generation: u64,
    inserted: &str,
    undo: &UndoPayload,
) -> Option<Candidate> {
    let replacement = undo.text.as_str();
    if crate::commands::audio::recording_generation_is_stale(generation)
        || secure()
        || !crate::recording::queue::desktop_dictation(generation)
        || inserted == replacement
    {
        return None;
    }
    let (record, reason) = capture_record(
        app,
        generation,
        inserted,
        replacement,
        SwapMode::SwapToReplacement(undo.origin),
    );
    Some(Candidate {
        epoch,
        generation,
        copy: Some(CopyFallback {
            generation,
            text: replacement.into(),
            reason,
        }),
        record,
    })
}

pub(super) fn command_copy_fallback(
    generation: u64,
    inserted: &str,
    original: Option<&str>,
    reason: SwapSkipped,
) -> Option<CopyFallback> {
    let original = original.filter(|text| !text.is_empty())?;
    (inserted != original).then_some(CopyFallback {
        generation,
        text: original.into(),
        reason,
    })
}

pub(crate) fn capture_command(
    app: &AppHandle,
    epoch: u64,
    generation: u64,
    inserted: &str,
    original: Option<&str>,
) -> Option<Candidate> {
    let original = original.unwrap_or("");
    if crate::commands::audio::recording_generation_is_stale(generation)
        || secure()
        || crate::recording::headless::is(generation)
        || !crate::recording::queue::is_command(generation)
        || (!original.is_empty() && inserted == original)
    {
        return None;
    }
    let mode = SwapMode::UndoOnly {
        replaced_utf16_len: original.encode_utf16().count(),
    };
    let (record, reason) = capture_record(app, generation, inserted, original, mode);
    let copy = command_copy_fallback(generation, inserted, Some(original), reason);
    if copy.is_none() && record.is_none() {
        return None;
    }
    Some(Candidate {
        epoch,
        generation,
        copy,
        record,
    })
}
