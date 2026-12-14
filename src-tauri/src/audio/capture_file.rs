//! The file a take's WAV is written to. It is a plain file, except for a
//! headless take run with disk faults (debug builds only), which fails the way a
//! full disk does (at open, at finalize, or for every write past a set amount
//! of audio, while rewriting the header in place still works), or with one
//! transient I/O error at a set amount of audio after which writes work again.
use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

/// Where a full disk is simulated for one capture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DiskFaults {
    pub open: bool,
    /// Audio bytes (after the header) that reach the file before writes fail.
    pub write_after_bytes: Option<u64>,
    /// One write fails there with a plain I/O error; later writes succeed.
    pub io_error: bool,
    pub finalize: bool,
}

pub(crate) struct CaptureFile {
    file: File,
    faults: DiskFaults,
    header: u64,
    position: u64,
    io_error_sent: bool,
}

/// The error a full disk gives: ENOSPC, or ERROR_DISK_FULL on Windows.
pub(crate) fn disk_full() -> std::io::Error {
    #[cfg(windows)]
    const CODE: i32 = 112;
    #[cfg(not(windows))]
    const CODE: i32 = 28;
    std::io::Error::from_raw_os_error(CODE)
}

/// A device I/O error: EIO, or ERROR_IO_DEVICE on Windows.
fn io_error() -> std::io::Error {
    #[cfg(windows)]
    const CODE: i32 = 1117;
    #[cfg(not(windows))]
    const CODE: i32 = 5;
    std::io::Error::from_raw_os_error(CODE)
}

pub(crate) type CaptureWriter = hound::WavWriter<BufWriter<CaptureFile>>;

pub(crate) fn create(
    path: &Path,
    spec: hound::WavSpec,
    faults: DiskFaults,
) -> Result<CaptureWriter, hound::Error> {
    if faults.open {
        return Err(hound::Error::IoError(disk_full()));
    }
    let file = File::create(path).map_err(hound::Error::IoError)?;
    let header = if spec.channels > 2 { 68 } else { 44 };
    let file = CaptureFile {
        file,
        faults,
        header,
        position: 0,
        io_error_sent: false,
    };
    let writer = if faults.write_after_bytes.is_some() {
        BufWriter::with_capacity(0, file)
    } else {
        BufWriter::new(file)
    };
    hound::WavWriter::new(writer, spec)
}

impl Write for CaptureFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut len = buf.len();
        if let Some(audio) = self.faults.write_after_bytes {
            let room = (self.header + audio).saturating_sub(self.position);
            if self.faults.io_error {
                if !self.io_error_sent && room == 0 && len > 0 {
                    self.io_error_sent = true;
                    return Err(io_error());
                }
                if !self.io_error_sent {
                    len = len.min(room as usize);
                }
            } else {
                if room == 0 && len > 0 {
                    return Err(disk_full());
                }
                len = len.min(room as usize);
            }
        }
        let wrote = self.file.write(&buf[..len])?;
        self.position += wrote as u64;
        Ok(wrote)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl Seek for CaptureFile {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        // hound seeks back to the header only to finalize it.
        if self.faults.finalize {
            return Err(disk_full());
        }
        self.position = self.file.seek(to)?;
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> hound::WavSpec {
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        }
    }

    #[test]
    fn a_full_disk_keeps_exactly_the_audio_written_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.wav");
        let faults = DiskFaults {
            write_after_bytes: Some(48_000 * 2),
            ..Default::default()
        };
        let mut writer = create(&path, spec(), faults).unwrap();
        let mut failed = false;
        for _ in 0..20 {
            let mut block = writer.get_i16_writer(9_600);
            for _ in 0..9_600 {
                block.write_sample(1i16);
            }
            if block.flush().is_err() {
                failed = true;
                break;
            }
        }
        assert!(failed, "writes past the room fail");
        drop(writer);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 44 + 48_000 * 2);
    }

    #[test]
    fn open_and_finalize_faults_fail_like_a_full_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.wav");
        let open = DiskFaults {
            open: true,
            ..Default::default()
        };
        let error = create(&path, spec(), open)
            .err()
            .expect("the faulted open must fail");
        assert!(
            matches!(&error, hound::Error::IoError(io) if io.raw_os_error() == Some(if cfg!(windows) { 112 } else { 28 }))
        );
        assert!(!path.exists());
        let finalize = DiskFaults {
            finalize: true,
            ..Default::default()
        };
        let mut writer = create(&path, spec(), finalize).unwrap();
        writer.write_sample(1i16).unwrap();
        assert!(writer.finalize().is_err());
    }

    #[test]
    fn one_io_error_then_writes_and_finalize_work() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.wav");
        let faults = DiskFaults {
            write_after_bytes: Some(15 * 48_000 * 2),
            io_error: true,
            ..Default::default()
        };
        let mut writer = create(&path, spec(), faults).unwrap();
        let mut errors = 0;
        for _ in 0..1501 {
            let mut block = writer.get_i16_writer(480);
            for _ in 0..480 {
                block.write_sample(1i16);
            }
            if block.flush().is_err() {
                errors += 1;
                break;
            }
        }
        assert_eq!(errors, 1, "exactly one write fails");
        assert!(
            writer.finalize().is_ok(),
            "the header is rewritten in place"
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            44 + 15 * 48_000 * 2
        );
        assert_eq!(
            hound::WavReader::open(path).unwrap().duration(),
            15 * 48_000
        );
    }
}
