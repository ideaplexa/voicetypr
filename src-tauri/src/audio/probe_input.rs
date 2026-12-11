//! A recorder input with no device, for the hidden `stop-probe` CLI: it hands
//! a clip to the recorder's own processing closure at real-time pace, in the
//! 10 ms periods of a WASAPI shared-mode stream. After the clip it hands over
//! digital silence until the recorder drops it, as a live microphone keeps
//! delivering after the speaker stops.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The device format the probe presents: 48 kHz mono 32-bit float, the usual
/// Windows shared-mode mix format.
pub(crate) const PROBE_RATE: u32 = 48_000;
const PERIOD_FRAMES: usize = PROBE_RATE as usize / 100;
const PERIOD: Duration = Duration::from_millis(10);

pub(crate) struct ProbeInput {
    samples: Arc<[f32]>,
    started: Arc<OnceLock<Instant>>,
}

impl ProbeInput {
    /// `samples` are mono at [`PROBE_RATE`]. The returned instant is set when
    /// the first period's audio began, so sample `i` is due at
    /// `started + i / PROBE_RATE`.
    pub(crate) fn new(samples: Vec<f32>) -> (Self, Arc<OnceLock<Instant>>) {
        let started = Arc::new(OnceLock::new());
        (
            Self {
                samples: samples.into(),
                started: started.clone(),
            },
            started,
        )
    }

    pub(crate) fn config(&self) -> cpal::SupportedStreamConfig {
        cpal::SupportedStreamConfig::new(
            1,
            cpal::SampleRate(PROBE_RATE),
            cpal::SupportedBufferSize::Unknown,
            cpal::SampleFormat::F32,
        )
    }

    /// The frames in each callback's buffer.
    pub(crate) fn period_frames(&self) -> usize {
        PERIOD_FRAMES
    }

    /// Start handing periods to `callback` on a thread of its own, each when
    /// its 10 ms of audio would have been captured. Dropping the feed stops it.
    pub(crate) fn play(self, mut callback: impl FnMut(&[f32]) + Send + 'static) -> ProbeFeed {
        let stop = Arc::new(AtomicBool::new(false));
        let feeding = stop.clone();
        let thread = std::thread::spawn(move || {
            let mut period = vec![0.0f32; PERIOD_FRAMES];
            let start = *self.started.get_or_init(Instant::now);
            let mut index = 0usize;
            loop {
                index += 1;
                let due = start + PERIOD * index as u32;
                if let Some(wait) = due.checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait);
                }
                if feeding.load(Ordering::Acquire) {
                    break;
                }
                fill_period(&self.samples, index - 1, &mut period);
                callback(&period);
            }
        });
        ProbeFeed {
            stop,
            thread: Some(thread),
        }
    }
}

/// Period `index` of `samples`, padded with silence past the end.
fn fill_period(samples: &[f32], index: usize, period: &mut [f32]) {
    let from = (index * period.len()).min(samples.len());
    let to = (from + period.len()).min(samples.len());
    let clip = &samples[from..to];
    period[..clip.len()].copy_from_slice(clip);
    period[clip.len()..].fill(0.0);
}

/// The running feed; the recorder drops it where it would tear a stream down.
pub(crate) struct ProbeFeed {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for ProbeFeed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::recorder::{
        AudioRecorder, CaptureInterrupt, RecordingReadiness, STOP_POST_ROLL,
    };

    /// The probe runs the recorder's real worker with no device: the WAV it
    /// writes holds the clip, in order, then the silence after it, post-roll
    /// included.
    #[test]
    fn a_probe_take_writes_the_clip_through_the_recorder() {
        let clip: Vec<f32> = (0..PROBE_RATE as usize / 5)
            .map(|i| ((i % 400) as f32 - 200.0) / 400.0)
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.wav");
        let (input, started) = ProbeInput::new(clip.clone());
        let mut recorder = AudioRecorder::new();
        recorder.set_probe_input(input);
        let ready = recorder
            .start_recording(
                path.to_str().unwrap(),
                None,
                true,
                1,
                CaptureInterrupt::default(),
                Arc::new(|| false),
                None,
                Instant::now(),
            )
            .unwrap();
        assert!(matches!(
            ready.blocking_recv(),
            Ok(RecordingReadiness::Ready { .. })
        ));
        let clip_end = *started.get().unwrap() + Duration::from_millis(300);
        std::thread::sleep(clip_end.saturating_duration_since(Instant::now()));
        recorder
            .stop_recording_with_post_roll(STOP_POST_ROLL)
            .unwrap();

        let mut reader = hound::WavReader::open(&path).unwrap();
        let spec = reader.spec();
        assert_eq!((spec.sample_rate, spec.channels), (PROBE_RATE, 1));
        let written: Vec<i16> = reader.samples::<i16>().map(Result::unwrap).collect();
        let post_roll = (PROBE_RATE as f64 * STOP_POST_ROLL.as_secs_f64()) as usize;
        assert!(written.len() >= clip.len() + post_roll);
        for (sample, expected) in written.iter().zip(&clip) {
            assert!((i32::from(*sample) - (expected * 32767.0) as i32).abs() <= 1);
        }
        assert!(written[clip.len()..].iter().all(|&sample| sample == 0));
    }
}
