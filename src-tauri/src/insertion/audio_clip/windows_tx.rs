//! The Windows clip clipboard transaction, kept free of Win32 so the same state
//! machine runs in production and in tests on every platform.
//!
//! Ownership is the clipboard sequence number. Every destructive step checks it
//! while the clipboard is open, where no other process can change it.
//!
//! No path or clipboard content may enter an error or a log.

use std::thread;
use std::time::Duration;

use super::ClipboardRestore;

const OPEN_ATTEMPTS: u32 = 5;
const OPEN_RETRY_DELAY: Duration = Duration::from_millis(5);

pub(super) const CF_TEXT: u32 = 1;
pub(super) const CF_OEMTEXT: u32 = 7;
pub(super) const CF_UNICODETEXT: u32 = 13;
pub(super) const CF_HDROP: u32 = 15;
pub(super) const CF_LOCALE: u32 = 16;

/// An open clipboard. Dropping it closes the clipboard. No write may clear the
/// clipboard on its own.
pub(super) trait ClipboardSession {
    /// Every format on the clipboard, or an error if the list may be partial.
    fn formats(&mut self) -> Result<Vec<u32>, ()>;
    fn text(&mut self) -> Result<String, ()>;
    fn files(&mut self) -> Result<Vec<String>, ()>;
    fn empty(&mut self) -> Result<(), ()>;
    fn set_text(&mut self, text: &str) -> Result<(), ()>;
    fn set_files(&mut self, files: &[String]) -> Result<(), ()>;
}

pub(super) trait ClipboardBackend: Send {
    type Session<'a>: ClipboardSession
    where
        Self: 'a;

    /// One attempt to open the clipboard.
    fn try_open(&self) -> Option<Self::Session<'_>>;
    /// The clipboard sequence number; `0` when it cannot be read.
    fn sequence(&self) -> u32;
}

#[derive(Debug, PartialEq, Eq)]
enum Snapshot {
    Text(String),
    Files(Vec<String>),
    Empty,
    /// Unreadable, or holding something that could not be put back whole.
    Unsupported,
}

pub(super) struct ClipboardFile<B> {
    backend: B,
    sequence: u32,
    snapshot: Snapshot,
}

fn open<B: ClipboardBackend>(backend: &B) -> Option<B::Session<'_>> {
    for attempt in 0..OPEN_ATTEMPTS {
        if attempt > 0 {
            thread::sleep(OPEN_RETRY_DELAY);
        }
        if let Some(session) = backend.try_open() {
            return Some(session);
        }
    }
    None
}

fn read_snapshot(session: &mut impl ClipboardSession) -> Snapshot {
    let Ok(formats) = session.formats() else {
        return Snapshot::Unsupported;
    };
    if formats.is_empty() {
        return Snapshot::Empty;
    }
    if formats.iter().all(|&format| format == CF_HDROP) {
        return match session.files() {
            Ok(files) if !files.is_empty() => Snapshot::Files(files),
            _ => Snapshot::Unsupported,
        };
    }
    // Windows synthesizes the other text formats from Unicode text.
    let plain_text = formats.contains(&CF_UNICODETEXT)
        && formats
            .iter()
            .all(|&format| matches!(format, CF_UNICODETEXT | CF_TEXT | CF_OEMTEXT | CF_LOCALE));
    if !plain_text {
        return Snapshot::Unsupported;
    }
    session.text().map_or(Snapshot::Unsupported, Snapshot::Text)
}

/// Empty the clipboard and put `snapshot` back, within one session.
fn write_snapshot(session: &mut impl ClipboardSession, snapshot: &Snapshot) -> bool {
    if matches!(snapshot, Snapshot::Unsupported) || session.empty().is_err() {
        return false;
    }
    match snapshot {
        Snapshot::Text(text) => session.set_text(text).is_ok(),
        Snapshot::Files(files) => session.set_files(files).is_ok(),
        Snapshot::Empty => true,
        Snapshot::Unsupported => false,
    }
}

/// The sequence under which the clipboard provably holds exactly `files`.
fn verified_sequence<B: ClipboardBackend>(
    backend: &B,
    before: u32,
    files: &[String],
) -> Option<u32> {
    let mut session = open(backend)?;
    let now = backend.sequence();
    if now == 0 || now == before {
        return None;
    }
    // A bare file list, as we wrote it: not our path republished among others.
    let formats = session.formats().ok()?;
    if formats.is_empty() || formats.iter().any(|&format| format != CF_HDROP) {
        return None;
    }
    let found = session.files().ok()?;
    (found == files && backend.sequence() == now).then_some(now)
}

/// Put the file at `path` on the clipboard, remembering what it replaces.
///
/// `on_published` runs as soon as the clipboard may reference `path`, including
/// when this then fails, so the caller never deletes a referenced file.
pub(super) fn place<B: ClipboardBackend>(
    backend: B,
    path: &str,
    current: &dyn Fn() -> Result<(), String>,
    on_published: &mut dyn FnMut(),
) -> Result<ClipboardFile<B>, String> {
    // The sequence is read after the contents: reading delay-rendered data can
    // advance it, and nothing else can while the clipboard is open.
    let (snapshot, before) = match open(&backend) {
        Some(mut session) => (read_snapshot(&mut session), backend.sequence()),
        None => (Snapshot::Unsupported, 0),
    };
    if snapshot == Snapshot::Unsupported {
        return Err(
            "Clipboard contains rich contents that cannot be safely restored; delivery skipped"
                .to_string(),
        );
    }
    if before == 0 {
        return Err("Clipboard ownership unavailable".to_string());
    }
    // Never with the clipboard open: this can take a while.
    current()?;

    let files = [path.to_owned()];
    let (inside, after) = {
        let mut session = open(&backend).ok_or_else(|| "Clipboard unavailable".to_string())?;
        if backend.sequence() != before {
            return Err("Clipboard changed before delivery; try again".to_string());
        }
        session
            .empty()
            .map_err(|()| "Clipboard could not be cleared".to_string())?;
        if session.set_files(&files).is_err() {
            if !write_snapshot(&mut session, &snapshot) {
                log::warn!("Audio clip clipboard rollback failed");
            }
            return Err("Clipboard file copy failed".to_string());
        }
        on_published();
        let inside = backend.sequence();
        drop(session);
        (inside, backend.sequence())
    };

    let sequence = if inside != 0 && inside != before && inside == after {
        inside
    } else {
        // Closing can advance the sequence by itself, so read our file back.
        verified_sequence(&backend, before, &files)
            .ok_or_else(|| "Clipboard changed during delivery; try again".to_string())?
    };
    Ok(ClipboardFile {
        backend,
        sequence,
        snapshot,
    })
}

impl<B: ClipboardBackend> ClipboardRestore for ClipboardFile<B> {
    /// Lock-free on purpose: placement proved this sequence holds our file, and
    /// opening the clipboard right before Ctrl+V would contend with clipboard
    /// managers and report a loss that did not happen.
    fn owns(&self) -> bool {
        self.sequence != 0 && self.backend.sequence() == self.sequence
    }

    fn restore(self: Box<Self>) -> bool {
        let Some(mut session) = open(&self.backend) else {
            return false;
        };
        // Checked with the clipboard open, so no newer copy can slip in.
        self.owns() && write_snapshot(&mut session, &self.snapshot)
    }
}

#[cfg(test)]
#[path = "windows_tx_tests.rs"]
mod tests;
