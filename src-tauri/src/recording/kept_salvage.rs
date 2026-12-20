use super::*;

/// `path` is a capture whose writer has stopped, so nothing can still be
/// adding to it. Any other file may have a writer we do not own.
fn writer_gone(path: &Path) -> bool {
    super::storage::CaptureFiles::for_path(path).is_some_and(|files| !files.writer_pending())
}

/// Whether `path` holds audio a retry or transcription can read. A capture
/// whose stopped writer never finalized its header (a full disk, a failed
/// finalize) is repaired in place first, so its audio is never stranded as
/// "still finishing".
pub(in crate::recording) fn readable_audio(path: &Path) -> bool {
    if super::storage::CaptureFiles::for_path(path).is_some_and(|files| files.writer_attached()) {
        return false;
    }
    finalized_wav(path)
        || (writer_gone(path) && durable::repair_in_place(path).is_ok_and(|ms| ms > 0))
}

pub(super) fn retryable_audio(path: &Path, kind: RecoveryKind) -> bool {
    if kind == RecoveryKind::Incomplete {
        matches!(salvage_stopped_capture(path), Salvage::Audio(_))
    } else {
        readable_audio(path)
    }
}

/// What a stopped capture left on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Salvage {
    /// Readable audio of this many ms.
    Audio(u64),
    /// No samples reached the disk.
    Nothing,
    /// Samples are on disk but could not be made readable yet; the kept path
    /// retries the repair.
    Unrepaired,
}

/// How a take whose recorder stopped with an error ends.
pub(crate) struct StoppedCapture {
    /// Nothing readable reached the disk: the loss is stated, nothing is kept.
    pub(crate) lost: bool,
    /// Kept as this kind for an explicit retry, never transcribed and
    /// delivered now; `None` with `lost` false means it goes on as whole.
    pub(crate) keep: Option<RecoveryKind>,
    /// What the pill says about it.
    pub(crate) note: Option<crate::outcome::Note>,
}

impl StoppedCapture {
    pub(crate) fn ends_before_delivery(&self) -> bool {
        self.lost || self.keep == Some(RecoveryKind::Incomplete)
    }
}

/// Judge a take whose recorder stopped with an error.
///
/// An incomplete capture (audio stopped reaching the disk partway: a failed
/// write, or a finalize that may have lost buffered samples) is never
/// delivered as if it were the take. Its surviving whole frames are repaired
/// and kept for Retry, with how much survived; nothing on disk is a stated
/// loss. A capture whose only fault is an unfinished header goes on as whole
/// once repaired. A cancelled take says nothing.
pub(crate) fn judge_stopped_capture(
    path: Option<&Path>,
    incomplete: bool,
    disk_full: bool,
    unfinalized: bool,
    writer_pending: bool,
    cancelled: bool,
) -> StoppedCapture {
    use crate::outcome::Note;
    let writer_pending = writer_pending && !(incomplete && path.is_some_and(writer_gone));
    let salvage = (!writer_pending && (incomplete || unfinalized))
        .then_some(path)
        .flatten()
        .map(salvage_stopped_capture);
    let lost = salvage == Some(Salvage::Nothing) || (incomplete && path.is_none());
    let keep = if lost {
        None
    } else if incomplete {
        Some(RecoveryKind::Incomplete)
    } else if unfinalized && !matches!(salvage, Some(Salvage::Audio(_))) {
        Some(RecoveryKind::Integrity)
    } else {
        None
    };
    let captured_ms = match salvage {
        None if lost => Some(0),
        Some(Salvage::Audio(ms)) => Some(ms),
        Some(Salvage::Nothing) => Some(0),
        Some(Salvage::Unrepaired) | None => None,
    };
    let note = if cancelled {
        None
    } else if incomplete && disk_full {
        Some(Note::DiskFull { captured_ms })
    } else if incomplete {
        Some(Note::WriteFailed { captured_ms })
    } else if lost {
        Some(Note::StorageFailed)
    } else {
        None
    };
    StoppedCapture { lost, keep, note }
}

/// [`readable_audio`] for the stop path, with the audio's length.
pub(crate) fn salvage_stopped_capture(path: &Path) -> Salvage {
    if super::storage::CaptureFiles::for_path(path).is_some_and(|files| files.writer_attached()) {
        return Salvage::Unrepaired;
    }
    if finalized_wav(path) {
        return match hound::WavReader::open(path) {
            Ok(reader) if reader.duration() > 0 && reader.spec().sample_rate > 0 => Salvage::Audio(
                (u64::from(reader.duration()) * 1000 / u64::from(reader.spec().sample_rate)).max(1),
            ),
            Ok(_) => Salvage::Nothing,
            Err(_) => Salvage::Unrepaired,
        };
    }
    if !writer_gone(path) {
        return Salvage::Unrepaired;
    }
    match std::fs::metadata(path) {
        Ok(m) if m.len() <= durable::WAV_HEADER_BYTES => return Salvage::Nothing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Salvage::Nothing,
        Err(_) => return Salvage::Unrepaired,
        Ok(_) => {}
    }
    match durable::repair_in_place(path) {
        Ok(0) => Salvage::Nothing,
        Ok(ms) => Salvage::Audio(ms),
        Err(_) => Salvage::Unrepaired,
    }
}

pub(in crate::recording) fn finalized_wav(path: &Path) -> bool {
    let mut header = [0; 68];
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(data) = durable::read_header(&mut file, &mut header) else {
        return false;
    };
    let riff_len = u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap()));
    let data_len = u64::from(u32::from_le_bytes(
        header[data - 4..data].try_into().unwrap(),
    ));
    riff_len + 8 == data as u64 + data_len && file.metadata().is_ok_and(|m| m.len() == riff_len + 8)
}
