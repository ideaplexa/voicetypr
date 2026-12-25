use std::path::Path;

use clipboard_rs::{Clipboard, ClipboardContext, ContentFormat};

use super::ClipboardRestore;

enum Snapshot {
    Text(String),
    Files(Vec<String>),
    Empty,
    Unsupported,
}

struct ClipboardFile {
    sequence: u32,
    snapshot: Snapshot,
}

fn sequence() -> u32 {
    unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() }
}

impl ClipboardRestore for ClipboardFile {
    fn owns(&self) -> bool {
        self.sequence != 0 && sequence() == self.sequence
    }

    fn restore(self: Box<Self>) -> bool {
        if sequence() != self.sequence {
            return false;
        }
        let Ok(clipboard) = ClipboardContext::new() else {
            return false;
        };
        match self.snapshot {
            Snapshot::Text(text) => clipboard.set_text(text).is_ok(),
            Snapshot::Files(files) => clipboard.set_files(files).is_ok(),
            Snapshot::Empty => clipboard.clear().is_ok(),
            Snapshot::Unsupported => false,
        }
    }
}

fn snapshot(clipboard: &ClipboardContext) -> Snapshot {
    let files = clipboard.has(ContentFormat::Files);
    let text = clipboard.has(ContentFormat::Text);
    let rich = clipboard.has(ContentFormat::Rtf)
        || clipboard.has(ContentFormat::Html)
        || clipboard.has(ContentFormat::Image);
    if rich || (files && text) {
        return Snapshot::Unsupported;
    }
    if files {
        return clipboard
            .get_files()
            .map(Snapshot::Files)
            .unwrap_or(Snapshot::Unsupported);
    }
    if text {
        return clipboard
            .get_text()
            .map(Snapshot::Text)
            .unwrap_or(Snapshot::Unsupported);
    }
    match clipboard.available_formats() {
        Ok(formats) if formats.is_empty() => Snapshot::Empty,
        _ => Snapshot::Unsupported,
    }
}

pub(super) fn place_file(
    path: &Path,
    current: &dyn Fn() -> Result<(), String>,
) -> Result<Box<dyn ClipboardRestore>, String> {
    let path = path
        .to_str()
        .ok_or_else(|| "Audio clip path is not representable".to_string())?
        .to_owned();
    let clipboard = ClipboardContext::new().map_err(|_| "Clipboard unavailable".to_string())?;
    let before = sequence();
    if before == 0 {
        return Err("Clipboard ownership unavailable".to_string());
    }
    let snapshot = snapshot(&clipboard);
    if matches!(snapshot, Snapshot::Unsupported) {
        return Err(
            "Clipboard contains rich contents that cannot be safely restored; delivery skipped"
                .to_string(),
        );
    }
    current()?;
    if sequence() != before {
        return Err("Clipboard changed before delivery; try again".to_string());
    }
    // clipboard-rs writes a real CF_HDROP list on Windows.
    clipboard
        .set_files(vec![path])
        .map_err(|_| "Clipboard file copy failed".to_string())?;
    let owned = sequence();
    if owned == 0 || owned == before {
        return Err("Clipboard file ownership unchanged".to_string());
    }
    Ok(Box::new(ClipboardFile {
        sequence: owned,
        snapshot,
    }) as Box<dyn ClipboardRestore>)
}
