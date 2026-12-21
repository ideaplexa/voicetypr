use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::audio::file_feed::{FileFeed, FEED_RATE as PROBE_RATE};
use crate::audio::recorder::{AudioRecorder, CaptureInterrupt, RecordingReadiness, STOP_POST_ROLL};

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
    let (input, started) = FileFeed::probe(clip.clone());
    let mut recorder = AudioRecorder::new();
    recorder.set_file_feed(input);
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
