//! A recorded file played as the microphone, for `voicetypr dictate take`.
//!
//! The decoded speech reaches the recorder's own audio callback in 10 ms
//! frames at real-time pace, so the take runs the capture, live preview, stop
//! and transcription path a microphone take runs, and no audio device is
//! opened. After the file ends the feed keeps delivering digital silence, as a
//! quiet room would, until the take stops.
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The rate of a typical built-in microphone, so the take is resampled to
/// 16 kHz on the way to the engine as a microphone take is.
pub const FEED_RATE: u32 = 48_000;
/// One 10 ms callback, the size CoreAudio and WASAPI usually deliver.
pub const FRAME_SAMPLES: usize = (FEED_RATE / 100) as usize;
const FRAME: Duration = Duration::from_millis(10);

/// Mono samples at [`FEED_RATE`], and whether the take has heard them all.
pub struct FileFeed {
    samples: Vec<f32>,
    played: AtomicBool,
    probe_start: Option<Arc<OnceLock<Instant>>>,
}

impl FileFeed {
    pub fn new(samples: Vec<f32>) -> Arc<Self> {
        Arc::new(Self {
            samples,
            played: AtomicBool::new(false),
            probe_start: None,
        })
    }

    /// The stop probe releases relative to the first sample. Deliver complete
    /// periods at their capture end, including a zero-padded final period.
    pub(crate) fn probe(mut samples: Vec<f32>) -> (Arc<Self>, Arc<OnceLock<Instant>>) {
        samples.resize(samples.len().next_multiple_of(FRAME_SAMPLES), 0.0);
        let started = Arc::new(OnceLock::new());
        (
            Arc::new(Self {
                samples,
                played: AtomicBool::new(false),
                probe_start: Some(started.clone()),
            }),
            started,
        )
    }

    /// Every sample of the file has reached the recorder.
    pub fn played(&self) -> bool {
        self.played.load(Ordering::SeqCst)
    }

    pub(crate) fn coverage(&self, path: &Path) -> Option<(u64, u64, u64)> {
        use std::io::Read;
        let mut file = std::fs::File::open(path).ok()?;
        let mut header = [0u8; 44];
        file.read_exact(&mut header).ok()?;
        if &header[..4] != b"RIFF"
            || &header[8..16] != b"WAVEfmt "
            || header[20..24] != [1, 0, 1, 0]
            || header[24..28] != FEED_RATE.to_le_bytes()
            || header[34..36] != [16, 0]
            || &header[36..40] != b"data"
        {
            return None;
        }
        let bytes = file.metadata().ok()?.len().checked_sub(44)?;
        if bytes % 2 != 0 {
            return None;
        }
        let samples = bytes / 2;
        let mut buffer = [0u8; 8192];
        let mut matched = 0;
        for chunk in self.samples[..self.samples.len().min(samples as usize)].chunks(4096) {
            let buf = &mut buffer[..chunk.len() * 2];
            file.read_exact(buf).ok()?;
            let count = chunk
                .iter()
                .zip(buf.chunks_exact(2))
                .take_while(|(s, pcm)| super::recorder::f32_to_i16(**s).to_le_bytes() == **pcm)
                .count();
            matched += count as u64;
            if count != chunk.len() {
                break;
            }
        }
        Some((self.samples.len() as u64, samples, matched))
    }

    pub(crate) fn stream_config(&self) -> cpal::SupportedStreamConfig {
        cpal::SupportedStreamConfig::new(
            1,
            cpal::SampleRate(FEED_RATE),
            cpal::SupportedBufferSize::Unknown,
            cpal::SampleFormat::F32,
        )
    }
}

/// Decode audio files (any format the app imports) into one mono feed at
/// [`FEED_RATE`], in order. Temporary files go to `scratch` and are removed.
pub fn decode(paths: &[&Path], scratch: &Path) -> Result<Vec<f32>, String> {
    let mut speech = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        let wav = scratch.join(format!(
            "voicetypr-feed-{}-{index}.wav",
            uuid::Uuid::new_v4().simple()
        ));
        let decoded = super::decode::normalize_to_wav(path, &wav).and_then(|()| {
            let mut reader = hound::WavReader::open(&wav).map_err(|e| e.to_string())?;
            reader
                .samples::<i16>()
                .map(|sample| sample.map(|s| f32::from(s) / 32768.0))
                .collect::<Result<Vec<f32>, _>>()
                .map_err(|e| e.to_string())
        });
        let _ = std::fs::remove_file(&wav);
        speech.extend(
            decoded.map_err(|e| format!("Audio file {} could not be read: {e}", index + 1))?,
        );
    }
    super::resampler::resample(&speech, 16_000, FEED_RATE)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PumpState {
    Waiting,
    Playing,
    Stopped,
}

/// Calls the recorder's callback with the feed's frames on a thread of its
/// own; stops and joins when dropped.
pub(crate) struct FilePump {
    state: Arc<(Mutex<PumpState>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl FilePump {
    pub(crate) fn new<F>(feed: Arc<FileFeed>, mut callback: F) -> Result<Self, String>
    where
        F: FnMut(&[f32], &[i16]) + Send + 'static,
    {
        let state = Arc::new((Mutex::new(PumpState::Waiting), Condvar::new()));
        let pump_state = state.clone();
        let thread = std::thread::Builder::new()
            .name("voicetypr-file-feed".into())
            .spawn(move || {
                let (lock, wake) = &*pump_state;
                let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                while *guard == PumpState::Waiting {
                    guard = wake.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
                if *guard == PumpState::Stopped {
                    return;
                }
                drop(guard);
                let silence = [0.0f32; FRAME_SAMPLES];
                let mut i16_frame = [0i16; FRAME_SAMPLES];
                let mut started = Instant::now();
                if let Some(origin) = &feed.probe_start {
                    let _ = origin.set(started);
                    started += FRAME;
                    std::thread::sleep(started.saturating_duration_since(Instant::now()));
                }
                let mut offset = 0usize;
                for frame in 1u32.. {
                    let end = (offset + FRAME_SAMPLES).min(feed.samples.len());
                    let chunk = if offset < end {
                        &feed.samples[offset..end]
                    } else {
                        &silence[..]
                    };
                    for (out, &sample) in i16_frame.iter_mut().zip(chunk) {
                        *out = super::recorder::f32_to_i16(sample);
                    }
                    callback(chunk, &i16_frame[..chunk.len()]);
                    offset = end;
                    if offset == feed.samples.len() {
                        feed.played.store(true, Ordering::SeqCst);
                    }
                    let due = started + FRAME * frame;
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let (guard, _) = wake
                        .wait_timeout_while(
                            guard,
                            due.saturating_duration_since(Instant::now()),
                            |s| *s == PumpState::Playing,
                        )
                        .unwrap_or_else(|e| e.into_inner());
                    if *guard == PumpState::Stopped {
                        break;
                    }
                }
            })
            .map_err(|e| format!("Failed to start the file feed: {e}"))?;
        Ok(Self {
            state,
            thread: Some(thread),
        })
    }

    fn set(&self, next: PumpState) {
        let (lock, wake) = &*self.state;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if *state != PumpState::Stopped {
            *state = next;
        }
        wake.notify_all();
    }
}

impl Drop for FilePump {
    fn drop(&mut self) {
        self.set(PumpState::Stopped);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What the recorder captures from: a device stream, or a file played as one.
pub(crate) enum CaptureStream {
    Device(cpal::Stream),
    File(FilePump),
}

impl CaptureStream {
    pub(crate) fn play(&self) -> Result<(), String> {
        use cpal::traits::StreamTrait;
        match self {
            Self::Device(stream) => stream.play().map_err(|e| e.to_string()),
            Self::File(pump) => {
                pump.set(PumpState::Playing);
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn silence_cannot_replace_a_missing_part_of_the_feed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.wav");
        let feed = FileFeed::new(vec![0.25, 0.5, 0.75]);
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: FEED_RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for value in [0.25, 0.75, 0.0, 0.0] {
            writer
                .write_sample(super::super::recorder::f32_to_i16(value))
                .unwrap();
        }
        writer.finalize().unwrap();
        assert_eq!(feed.coverage(&path), Some((3, 4, 1)));
    }

    #[test]
    fn pump_plays_the_file_at_real_time_pace_then_silence_until_dropped() {
        let feed = FileFeed::new(vec![0.5; FRAME_SAMPLES * 5 + 7]);
        let (tx, rx) = mpsc::channel();
        let pump = FilePump::new(feed.clone(), move |f32s: &[f32], i16s: &[i16]| {
            let _ = tx.send((f32s.len(), i16s.len(), f32s.iter().any(|s| *s != 0.0)));
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(30));
        assert!(rx.try_recv().is_err(), "nothing plays before play()");
        let started = Instant::now();
        let stream = CaptureStream::File(pump);
        stream.play().unwrap();
        let frames: Vec<_> = (0..9).map(|_| rx.recv().unwrap()).collect();
        assert!(
            started.elapsed() >= Duration::from_millis(75),
            "paced, not instant"
        );
        assert!(feed.played());
        assert_eq!(frames[5], (7, 7, true));
        assert!(frames[..5]
            .iter()
            .all(|f| *f == (FRAME_SAMPLES, FRAME_SAMPLES, true)));
        assert!(frames[6..]
            .iter()
            .all(|f| *f == (FRAME_SAMPLES, FRAME_SAMPLES, false)));
        drop(stream);
    }

    #[test]
    fn dropping_a_pump_that_never_played_returns() {
        let feed = FileFeed::new(vec![0.0; 10]);
        let pump = FilePump::new(feed.clone(), |_: &[f32], _: &[i16]| {}).unwrap();
        drop(pump);
        assert!(!feed.played());
    }
}
