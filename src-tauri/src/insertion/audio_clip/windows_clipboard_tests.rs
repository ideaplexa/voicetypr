//! These use the real Windows clipboard.

use std::path::Path;

use serial_test::serial;

use super::*;

const OLD: &str = "old text — ünïcode 音声 🎙️\r\nsecond line";

fn open() -> Win32Session {
    for _ in 0..100 {
        if let Some(session) = Win32Clipboard.try_open() {
            return session;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("clipboard stayed busy");
}

fn copy_text(text: &str) {
    let mut session = open();
    session.empty().unwrap();
    session.set_text(text).unwrap();
}

fn place(path: &str) -> Box<dyn ClipboardRestore> {
    let mut published = false;
    let clip = place_file(Path::new(path), &|| Ok(()), &mut || published = true).unwrap();
    assert!(published);
    clip
}

const CLIP: &str = r"C:\Temp\voice clips\ünïcode 音声 🎙️.wav";

#[test]
#[serial(clipboard)]
fn clip_replaces_the_old_text_and_restore_brings_it_back() {
    copy_text(OLD);
    let clip = place(CLIP);
    {
        let mut session = open();
        assert_eq!(session.files().unwrap(), [CLIP]);
        assert!(session.text().is_err(), "old text must be cleared");
    }
    assert!(clip.owns());
    assert!(clip.restore());
    assert_eq!(open().text().unwrap(), OLD);
}

#[test]
#[serial(clipboard)]
fn copied_files_come_back_in_order() {
    let files = [
        r"C:\Temp\b file.txt".to_string(),
        r"\\server\share\ä.txt".to_string(),
        r"C:\Temp\b file.txt".to_string(),
    ];
    {
        let mut session = open();
        session.empty().unwrap();
        session.set_files(&files).unwrap();
    }
    assert!(place(CLIP).restore());
    assert_eq!(open().files().unwrap(), files);
}

#[test]
#[serial(clipboard)]
fn empty_clipboard_stays_empty_after_restore() {
    open().empty().unwrap();
    assert!(place(CLIP).restore());
    assert!(open().formats().unwrap().is_empty());
}

#[test]
#[serial(clipboard)]
fn newer_copy_survives_restore() {
    copy_text(OLD);
    let clip = place(CLIP);
    copy_text("newer copy");
    assert!(!clip.owns());
    assert!(!clip.restore());
    assert_eq!(open().text().unwrap(), "newer copy");
}
