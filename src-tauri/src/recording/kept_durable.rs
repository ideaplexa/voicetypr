//! Blocking recovery commits only, never used by the real-time audio writer.
use std::{io, path::Path};

/// Create a kept-recordings directory with owner-only `0700` permissions on Unix.
pub(super) fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    crate::recording::file_jobs::private_directory(dir)?;
    tighten_private_dir(dir);
    Ok(())
}

/// Tighten an existing directory to owner-only `0700` permissions on Unix.
pub(super) fn tighten_private_dir(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Tighten an existing regular file to owner-only `0600` permissions on Unix.
pub(super) fn enforce_private_file_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !m.is_symlink()) {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Verify `dir` is an existing non-alias directory and tighten its Unix mode to `0700`.
pub(super) fn verify_private_dir(dir: &Path) -> bool {
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && !super::persistent::alias(&m)) {
        return false;
    }
    tighten_private_dir(dir);
    true
}

pub(super) fn sync_file(path: &Path) -> io::Result<()> {
    enforce_private_file_permissions(path);
    std::fs::OpenOptions::new()
        .read(true)
        .write(cfg!(windows))
        .open(path)?
        .sync_all()
}

pub(super) fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        // Windows replacement uses MOVEFILE_WRITE_THROUGH below. Opening a
        // directory and calling FlushFileBuffers is not supported there.
        let _ = path;
        Ok(())
    }
}

fn rename(source: &Path, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::{
            core::PCWSTR,
            Win32::Storage::FileSystem::{
                MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
            },
        };
        let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
        let target: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            MoveFileExW(
                PCWSTR(source.as_ptr()),
                PCWSTR(target.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        }
        .map_err(io::Error::other)
    }
    #[cfg(not(windows))]
    std::fs::rename(source, target)
}

pub(super) fn replace_index(file: tempfile::NamedTempFile, target: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    file.as_file().sync_all()?;
    let source = file.into_temp_path();
    rename(&source, target)?;
    sync_parent(target)
}

/// The canonical PCM header hound writes for a 16-bit capture.
pub(super) const WAV_HEADER_BYTES: u64 = 44;

/// Where our recorder's PCM16 audio starts in `input`, and how many bytes of
/// whole frames follow it, whatever the header claims.
struct Layout {
    data_start: u64,
    data_len: u64,
    frame_bytes: u64,
    sample_rate: u32,
}

pub(super) fn read_header(file: &mut std::fs::File, header: &mut [u8; 68]) -> io::Result<usize> {
    use io::Read;
    file.read_exact(&mut header[..44])?;
    if &header[..4] != b"RIFF" || &header[8..16] != b"WAVEfmt " {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let start = match u32::from_le_bytes(header[16..20].try_into().unwrap()) {
        16 => 44,
        40 => {
            file.read_exact(&mut header[44..])?;
            68
        }
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    if &header[start - 8..start - 4] != b"data" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(start)
}

fn layout(path: &Path) -> io::Result<(std::fs::File, Layout)> {
    let mut input = std::fs::File::open(path)?;
    let mut header = [0; 68];
    let start = read_header(&mut input, &mut header)?;
    header[start - 4..start].fill(0);
    let reader = hound::WavReader::new(&header[..start]).map_err(io::Error::other)?;
    let spec = reader.spec();
    if spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
        || spec.channels == 0
        || spec.sample_rate == 0
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let data_start = start as u64;
    let frame_bytes = u64::from(spec.channels) * 2;
    let available = input
        .metadata()?
        .len()
        .checked_sub(data_start)
        .ok_or(io::ErrorKind::InvalidData)?;
    let data_len = available / frame_bytes * frame_bytes;
    if data_start < 8 || data_start + data_len - 8 > u64::from(u32::MAX) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let layout = Layout {
        data_start,
        data_len,
        frame_bytes,
        sample_rate: spec.sample_rate,
    };
    Ok((input, layout))
}

/// Cut `file` to whole frames and write the RIFF and data sizes for them.
fn write_sizes(file: &mut std::fs::File, layout: &Layout) -> io::Result<()> {
    use io::{Seek, SeekFrom, Write};
    let end = layout.data_start + layout.data_len;
    file.set_len(end)?;
    file.seek(SeekFrom::Start(layout.data_start - 4))?;
    file.write_all(&(layout.data_len as u32).to_le_bytes())?;
    file.seek(SeekFrom::Start(4))?;
    file.write_all(&((end - 8) as u32).to_le_bytes())
}

/// A stopped writer's capture whose header never got its sizes (the disk
/// filled, or finalize failed): write the sizes of the whole frames on disk
/// into the file itself. A full disk has no room for a copy, and shrinking or
/// overwriting eight bytes needs none. Returns the audio's length in ms.
pub(super) fn repair_in_place(path: &Path) -> io::Result<u64> {
    let (input, layout) = layout(path)?;
    drop(input);
    if layout.data_len == 0 {
        return Ok(0);
    }
    let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
    write_sizes(&mut file, &layout)?;
    file.sync_all()?;
    Ok((layout.data_len / layout.frame_bytes * 1000 / u64::from(layout.sample_rate)).max(1))
}

/// Startup only, after the old process/writer is gone. Repair a separate copy
/// of our recorder's PCM16 WAV, preserving the original on every failure.
pub(super) fn recover_interrupted_capture(source: &Path, target: &Path) -> io::Result<()> {
    use io::{Read, Seek, SeekFrom, Write};
    if source == target {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let (mut input, layout) = layout(source)?;
    if layout.data_len == 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let end = layout.data_start + layout.data_len;
    let mut file = tempfile::Builder::new()
        .prefix(".index-")
        .tempfile_in(target.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    input.seek(SeekFrom::Start(0))?;
    if io::copy(&mut input.take(end), &mut file)? != end {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    write_sizes(file.as_file_mut(), &layout)?;
    file.flush()?;
    replace_index(file, target)?;
    let _ = unlink_committed(source);
    Ok(())
}

pub(super) fn unlink_committed(path: &Path) -> bool {
    (std::fs::remove_file(path).is_ok()
        || std::fs::symlink_metadata(path)
            .err()
            .is_some_and(|e| e.kind() == io::ErrorKind::NotFound))
        && sync_parent(path).is_ok()
}

fn unlink_without_intent_allowed(windows: bool) -> bool {
    // Windows has no directory flush here. Plain DeleteFile cannot substitute
    // for a write-through tombstone commit, even when it reports success.
    !windows
}

pub(super) fn unlink_without_intent(path: &Path) -> bool {
    unlink_without_intent_allowed(cfg!(windows)) && unlink_committed(path)
}

pub(super) fn move_audio(source: &Path, target: &Path) -> bool {
    // Flush sample data and the finalized header before publishing ownership.
    enforce_private_file_permissions(source);
    if sync_file(source).is_err() {
        return false;
    }
    if rename(source, target).is_ok() {
        enforce_private_file_permissions(target);
        // Even if the directory flush fails, ownership has already moved.
        // Index publication retries the flush and reports a storage failure.
        let _ = sync_parent(target);
        let _ = sync_parent(source);
        return true;
    }
    copy_audio(source, target)
}

fn copy_audio(source: &Path, target: &Path) -> bool {
    // A cross-volume copy must be durable before the only original is unlinked.
    if std::fs::copy(source, target).is_err() {
        let _ = std::fs::remove_file(target);
        return false;
    }
    enforce_private_file_permissions(target);
    if sync_file(target).is_err() || sync_parent(target).is_err() {
        let _ = std::fs::remove_file(target);
        return false;
    }
    // Failure to unlink leaves an extra original, never loses the durable copy.
    if std::fs::remove_file(source).is_ok() {
        let _ = sync_parent(source);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_requires_durable_intent_before_acknowledging_deletion() {
        assert!(!unlink_without_intent_allowed(true));
        assert!(unlink_without_intent_allowed(false));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("original.wav");
        std::fs::write(&path, b"owned audio").unwrap();
        assert_eq!(unlink_without_intent(&path), !cfg!(windows));
        assert_eq!(path.exists(), cfg!(windows));
    }

    #[test]
    fn copy_failure_keeps_the_original_and_success_publishes_all_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let target = dir.path().join("target");
        std::fs::write(&source, b"finalized samples").unwrap();
        std::fs::create_dir(&target).unwrap();
        assert!(!copy_audio(&source, &target));
        assert_eq!(std::fs::read(&source).unwrap(), b"finalized samples");
        std::fs::remove_dir(&target).unwrap();
        assert!(copy_audio(&source, &target));
        assert_eq!(std::fs::read(&target).unwrap(), b"finalized samples");
        assert!(!source.exists());
    }

    #[cfg(unix)]
    #[test]
    fn kept_directory_and_waiting_audio_enforce_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let data = tempfile::tempdir().unwrap();
        let captures = data.path().join("captures").join("take-1");
        std::fs::create_dir_all(&captures).unwrap();
        let source = captures.join("audio.wav");
        std::fs::write(&source, b"RIFFkept").unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o644)).unwrap();

        let waiting = super::super::persistent::WaitingAudio::index(
            data.path(),
            &source,
            crate::recording::origin::Origin::Local,
        )
        .expect("waiting audio should be indexed");

        let dir = data.path().join(super::super::persistent::DIRECTORY);
        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "failed-recordings dir must be 0700");

        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        let wav = entries
            .iter()
            .find(|p| p.extension().is_some_and(|e| e == "wav"))
            .expect("waiting wav should exist");
        let json = entries
            .iter()
            .find(|p| p.extension().is_some_and(|e| e == "json"))
            .expect("waiting index json should exist");

        let audio_mode = std::fs::metadata(wav).unwrap().permissions().mode() & 0o777;
        assert_eq!(audio_mode, 0o600, "kept wav must be 0600");
        let index_mode = std::fs::metadata(json).unwrap().permissions().mode() & 0o777;
        assert_eq!(index_mode, 0o600, "kept index json must be 0600");

        drop(waiting);
    }
}
