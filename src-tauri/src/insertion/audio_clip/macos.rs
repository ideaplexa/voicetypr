use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardWriting};
use objc2_foundation::{ns_string, NSArray, NSData, NSString};

use super::{available_clip_path, private_file, ClipboardRestore, EncodedClip};

const AFCONVERT_TIMEOUT: Duration = Duration::from_secs(20);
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

impl ClipboardRestore for PasteboardFile {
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

pub(super) fn place_file(
    path: &Path,
    current: &dyn Fn() -> Result<(), String>,
) -> Result<Box<dyn ClipboardRestore>, String> {
    let path = path
        .to_str()
        .ok_or_else(|| "Audio clip path is not representable".to_string())?
        .to_owned();
    objc2::rc::autoreleasepool(|_| {
        let board = NSPasteboard::generalPasteboard();
        let before = board.changeCount();
        // Never overwrite clipboard contents that cannot be reliably snapshotted
        // and restored afterwards.
        let original = snapshot(&board).ok_or_else(|| {
            "Clipboard could not be safely snapshotted before delivery".to_string()
        })?;
        current()?;
        if board.changeCount() != before {
            return Err("Clipboard changed before delivery; try again".to_string());
        }

        let item = NSPasteboardItem::new();
        let path_string = NSString::from_str(&path);
        let filenames = NSArray::arrayWithObject(&*path_string);
        // The legacy filenames property list is still what Finder and several
        // Electron targets key on; the modern file-url representation is included
        // for apps that only read public.file-url.
        let legacy_written = unsafe {
            item.setPropertyList_forType(&filenames, ns_string!("NSFilenamesPboardType"))
        };
        let url = percent_encoded_file_url(&path);
        let url_written =
            item.setString_forType(&NSString::from_str(&url), ns_string!("public.file-url"));
        if !legacy_written || !url_written {
            return Err("Clipboard file representation unavailable".to_string());
        }
        let owned = board.clearContents();
        if board.changeCount() != owned
            || !board.writeObjects(&NSArray::from_slice(&[ProtocolObject::<
                dyn NSPasteboardWriting,
            >::from_ref(&*item)]))
        {
            restore_snapshot(&board, &original, owned);
            return Err("Clipboard file copy failed or ownership changed".to_string());
        }
        Ok(Box::new(PasteboardFile { original, owned }) as Box<dyn ClipboardRestore>)
    })
}

fn wait_for_command(mut child: std::process::Child) -> Result<std::process::ExitStatus, String> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if started.elapsed() < AFCONVERT_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Audio encoder timed out".to_string());
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Audio encoder status unavailable".to_string());
            }
        }
    }
}

fn encode_aac(afconvert: &Path, input: &Path, output: &Path) -> Result<(), String> {
    // Lease the target path for the duration of afconvert so a concurrent
    // sweep/reset cannot race the in-progress output, and remove any partial
    // artifact on every failure or timeout exit.
    let _output_lease = crate::recording::kept::protect_path(output);
    let child = Command::new(afconvert)
        .arg("-f")
        .arg("m4af")
        .arg("-d")
        .arg("aac")
        .arg(input)
        .arg(output)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Audio encoder unavailable".to_string())?;
    let status = match wait_for_command(child) {
        Ok(status) => status,
        Err(error) => {
            let _ = std::fs::remove_file(output);
            return Err(error);
        }
    };
    if status.success() && output.is_file() {
        private_file(output);
        Ok(())
    } else {
        let _ = std::fs::remove_file(output);
        Err("Audio encoder failed".to_string())
    }
}

fn encode_with_afconvert(
    input: &Path,
    dir: &Path,
    afconvert: &Path,
) -> Result<EncodedClip, String> {
    // Normalize into an owned audio-clip WAV name. If the process dies before
    // AAC conversion finishes, the privacy sweep still recognizes this file.
    let normalized_path = available_clip_path(dir, "wav")?;
    crate::audio::decode::normalize_to_wav(input, &normalized_path)
        .map_err(|_| "Audio clip could not be prepared".to_string())?;
    private_file(&normalized_path);
    struct NormalizeCleanup {
        path: PathBuf,
        keep: bool,
    }
    impl NormalizeCleanup {
        fn keep(mut self) -> PathBuf {
            self.keep = true;
            self.path.clone()
        }
    }
    impl Drop for NormalizeCleanup {
        fn drop(&mut self) {
            if !self.keep {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
    let normalized = NormalizeCleanup {
        path: normalized_path,
        keep: false,
    };

    let output = available_clip_path(dir, "m4a")?;
    if encode_aac(afconvert, &normalized.path, &output).is_ok() {
        return Ok(EncodedClip::new(output));
    }

    // The compact encoder is best-effort. The canonical WAV is already the
    // fallback artifact, so keep it rather than copying the voice a second time.
    Ok(EncodedClip::new(normalized.keep()))
}

pub(super) fn encode(input: &Path, dir: &Path) -> Result<EncodedClip, String> {
    encode_with_afconvert(input, dir, Path::new("/usr/bin/afconvert"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_urls_percent_encode_bytes_but_keep_path_separators() {
        assert_eq!(
            percent_encoded_file_url("/tmp/a clip-ü.m4a"),
            "/tmp/a clip-ü.m4a"
                .replace("/tmp/", "file:///tmp/")
                .replace(' ', "%20")
                .replace("ü", "%C3%BC")
        );
    }

    #[test]
    fn afconvert_failure_falls_back_to_private_wav() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("input.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&input, spec).unwrap();
        writer.write_sample(0i16).unwrap();
        writer.finalize().unwrap();

        let missing_encoder = root.path().join("missing-afconvert");
        let clip = encode_with_afconvert(&input, root.path(), &missing_encoder).unwrap();
        assert_eq!(
            clip.path().extension().and_then(|e| e.to_str()),
            Some("wav")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(clip.path()).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let stray: Vec<_> = root
            .path()
            .read_dir()
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name != "input.wav" && !name.starts_with("audio-clip-"))
            .collect();
        assert!(
            stray.is_empty(),
            "no intermediate or partial artifacts remain: {stray:?}"
        );
    }
}
