//! Win32 side of the clip clipboard transaction in [`super::windows_tx`].

use std::path::Path;

use clipboard_win::{options::NoClear, raw, Clipboard};
use windows::Win32::Foundation::{GetLastError, SetLastError, ERROR_SUCCESS};

use super::windows_tx::{self, ClipboardBackend, ClipboardSession};
use super::ClipboardRestore;

struct Win32Clipboard;

/// Open until dropped.
struct Win32Session {
    _open: Clipboard,
}

impl ClipboardBackend for Win32Clipboard {
    type Session<'a> = Win32Session;

    fn try_open(&self) -> Option<Win32Session> {
        Clipboard::new()
            .ok()
            .map(|open| Win32Session { _open: open })
    }

    fn sequence(&self) -> u32 {
        raw::seq_num().map_or(0, |sequence| sequence.get())
    }
}

impl ClipboardSession for Win32Session {
    fn formats(&mut self) -> Result<Vec<u32>, ()> {
        // A zero count is only a failure if the call set an error, so drop any
        // stale one first.
        // SAFETY: sets this thread's last-error value and nothing else.
        unsafe { SetLastError(ERROR_SUCCESS) };
        let count = raw::count_formats().ok_or(())?;
        // Enumeration ends the same way on failure as at the end of the list:
        // only the last error and the count tell them apart.
        // SAFETY: as above.
        unsafe { SetLastError(ERROR_SUCCESS) };
        let formats: Vec<u32> = raw::EnumFormats::new().collect();
        // SAFETY: reads this thread's last-error value.
        let error = unsafe { GetLastError() };
        if error == ERROR_SUCCESS && formats.len() == count {
            Ok(formats)
        } else {
            Err(())
        }
    }

    fn text(&mut self) -> Result<String, ()> {
        let mut bytes = Vec::new();
        raw::get_string(&mut bytes).map_err(drop)?;
        String::from_utf8(bytes).map_err(drop)
    }

    fn files(&mut self) -> Result<Vec<String>, ()> {
        let mut files = Vec::new();
        raw::get_file_list(&mut files).map_err(drop)?;
        Ok(files)
    }

    fn empty(&mut self) -> Result<(), ()> {
        raw::empty().map_err(drop)
    }

    fn set_text(&mut self, text: &str) -> Result<(), ()> {
        raw::set_string_with(text, NoClear).map_err(drop)
    }

    fn set_files(&mut self, files: &[String]) -> Result<(), ()> {
        raw::set_file_list_with(files, NoClear).map_err(drop)
    }
}

pub(super) fn place_file(
    path: &Path,
    current: &dyn Fn() -> Result<(), String>,
    on_published: &mut dyn FnMut(),
) -> Result<Box<dyn ClipboardRestore>, String> {
    let path = path
        .to_str()
        .ok_or_else(|| "Audio clip path is not representable".to_string())?;
    let clip = windows_tx::place(Win32Clipboard, path, current, on_published)?;
    Ok(Box::new(clip))
}

#[cfg(test)]
#[path = "windows_clipboard_tests.rs"]
mod tests;
