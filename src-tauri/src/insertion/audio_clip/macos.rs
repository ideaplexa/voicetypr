use std::path::Path;

use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardWriting};
use objc2_foundation::{ns_string, NSArray, NSData, NSString};

use super::ClipboardRestore;

type Snapshot = Vec<Vec<(String, Vec<u8>)>>;

fn snapshot(board: &NSPasteboard) -> Option<Snapshot> {
    let count = board.changeCount();
    let mut result = Vec::new();
    let items = board.pasteboardItems()?;
    for item in items.iter() {
        let mut formats = Vec::new();
        for kind in item.types().iter() {
            let data = item.dataForType(&kind)?;
            formats.push((kind.to_string(), data.to_vec()));
        }
        if formats.is_empty() {
            return None;
        }
        result.push(formats);
    }
    (board.changeCount() == count).then_some(result)
}

fn restore_snapshot(board: &NSPasteboard, original: &Snapshot, mut owned: isize) -> bool {
    let mut items = Vec::with_capacity(original.len());
    for formats in original {
        let item = NSPasteboardItem::new();
        for (kind, bytes) in formats {
            if !item.setData_forType(&NSData::with_bytes(bytes), &NSString::from_str(kind)) {
                return false;
            }
        }
        items.push(item);
    }
    let objects: Vec<_> = items
        .iter()
        .map(|item| ProtocolObject::<dyn NSPasteboardWriting>::from_ref(&**item))
        .collect();
    let objects = NSArray::from_slice(&objects);
    if board.changeCount() != owned {
        return false;
    }
    owned = board.clearContents();
    board.changeCount() == owned && (original.is_empty() || board.writeObjects(&objects))
}

struct PasteboardFile {
    original: Snapshot,
    owned: isize,
}

impl PasteboardFile {
    fn owns_on(&self, board: &NSPasteboard) -> bool {
        board.changeCount() == self.owned
    }
}

impl ClipboardRestore for PasteboardFile {
    fn owns(&self) -> bool {
        objc2::rc::autoreleasepool(|_| self.owns_on(&NSPasteboard::generalPasteboard()))
    }

    fn restore(self: Box<Self>) -> bool {
        objc2::rc::autoreleasepool(|_| {
            restore_snapshot(
                &NSPasteboard::generalPasteboard(),
                &self.original,
                self.owned,
            )
        })
    }
}

fn percent_encoded_file_url(path: &str) -> String {
    let mut url = String::from("file://");
    for byte in path.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                url.push(*byte as char)
            }
            _ => url.push_str(&format!("%{byte:02X}")),
        }
    }
    url
}

fn place_file_on_board(
    board: &NSPasteboard,
    path: &Path,
    current: &dyn Fn() -> Result<(), String>,
) -> Result<PasteboardFile, String> {
    let path = path
        .to_str()
        .ok_or_else(|| "Audio clip path is not representable".to_string())?
        .to_owned();
    let before = board.changeCount();
    // Never overwrite clipboard contents that cannot be reliably snapshotted
    // and restored afterwards.
    let original = snapshot(board)
        .ok_or_else(|| "Clipboard could not be safely snapshotted before delivery".to_string())?;
    current()?;
    if board.changeCount() != before {
        return Err("Clipboard changed before delivery; try again".to_string());
    }

    let item = NSPasteboardItem::new();
    let url = percent_encoded_file_url(&path);
    if !item.setString_forType(&NSString::from_str(&url), ns_string!("public.file-url")) {
        return Err("Clipboard file representation unavailable".to_string());
    }
    let mut owned = board.clearContents();
    if board.changeCount() != owned
        || !board.writeObjects(&NSArray::from_slice(&[ProtocolObject::<
            dyn NSPasteboardWriting,
        >::from_ref(&*item)]))
    {
        restore_snapshot(board, &original, owned);
        return Err("Clipboard file copy failed or ownership changed".to_string());
    }
    // Best-effort legacy filenames property list on the pasteboard itself
    // (NSPasteboardItem only accepts UTIs and rejects NSFilenamesPboardType on
    // modern AppKit). Never fail delivery if legacy declaration is declined.
    if board.changeCount() == owned {
        let path_string = NSString::from_str(&path);
        let filenames = NSArray::arrayWithObject(&*path_string);
        let legacy_types = NSArray::from_slice(&[ns_string!("NSFilenamesPboardType")]);
        let next_count = unsafe { board.addTypes_owner(&legacy_types, None) };
        if next_count > 0 && board.changeCount() == next_count {
            owned = next_count;
            let _ = unsafe {
                board.setPropertyList_forType(&filenames, ns_string!("NSFilenamesPboardType"))
            };
        }
    }
    Ok(PasteboardFile { original, owned })
}

pub(super) fn place_file(
    path: &Path,
    current: &dyn Fn() -> Result<(), String>,
) -> Result<Box<dyn ClipboardRestore>, String> {
    objc2::rc::autoreleasepool(|_| {
        let board = NSPasteboard::generalPasteboard();
        place_file_on_board(&board, path, current)
            .map(|placed| Box::new(placed) as Box<dyn ClipboardRestore>)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[serial_test::serial]
    fn private_pasteboard_places_file_url_and_restores_original_bytes() {
        objc2::rc::autoreleasepool(|_| {
            let board = NSPasteboard::pasteboardWithUniqueName();
            let seed = NSPasteboardItem::new();
            assert!(seed.setString_forType(
                ns_string!("original text"),
                ns_string!("public.utf8-plain-text")
            ));
            board.clearContents();
            assert!(board.writeObjects(&NSArray::from_slice(&[ProtocolObject::<
                dyn NSPasteboardWriting,
            >::from_ref(&*seed)])));

            let clip_path = Path::new("/tmp/audio clip-test.wav");
            let placed = place_file_on_board(&board, clip_path, &|| Ok(())).unwrap();
            let written_url = board
                .stringForType(ns_string!("public.file-url"))
                .expect("public.file-url must be readable on the pasteboard")
                .to_string();
            assert_eq!(written_url, "file:///tmp/audio%20clip-test.wav");
            assert!(placed.owns_on(&board));

            assert!(restore_snapshot(&board, &placed.original, placed.owned));
            let restored = board
                .stringForType(ns_string!("public.utf8-plain-text"))
                .expect("original clipboard text must be restored")
                .to_string();
            assert_eq!(restored, "original text");
        });
    }

    #[test]
    #[serial_test::serial]
    fn private_pasteboard_restore_respects_newer_clipboard_owner() {
        objc2::rc::autoreleasepool(|_| {
            let board = NSPasteboard::pasteboardWithUniqueName();
            board.clearContents();
            let placed =
                place_file_on_board(&board, Path::new("/tmp/clip.wav"), &|| Ok(())).unwrap();
            assert!(placed.owns_on(&board));

            let newer = NSPasteboardItem::new();
            assert!(newer.setString_forType(
                ns_string!("newer copy"),
                ns_string!("public.utf8-plain-text")
            ));
            board.clearContents();
            assert!(board.writeObjects(&NSArray::from_slice(&[ProtocolObject::<
                dyn NSPasteboardWriting,
            >::from_ref(&*newer)])));

            assert!(!placed.owns_on(&board));
            assert!(!restore_snapshot(&board, &placed.original, placed.owned));
            assert_eq!(
                board
                    .stringForType(ns_string!("public.utf8-plain-text"))
                    .unwrap()
                    .to_string(),
                "newer copy"
            );
        });
    }

    #[test]
    fn file_urls_percent_encode_bytes_but_keep_path_separators() {
        assert_eq!(
            percent_encoded_file_url("/tmp/a clip-ü.wav"),
            "/tmp/a clip-ü.wav"
                .replace("/tmp/", "file:///tmp/")
                .replace(' ', "%20")
                .replace("ü", "%C3%BC")
        );
    }
}
