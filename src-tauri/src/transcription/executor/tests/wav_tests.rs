use super::test_support::write_wav;
use super::{effective_parakeet_audio_duration_ms, watchdog_budget_for, wav_duration_ms};
use crate::transcription::input::is_normalized_wav;
use crate::transcription::request::TimeoutPolicy;
use std::path::Path;
use std::time::Duration;
use tempfile::NamedTempFile;

#[test]
fn is_normalized_wav_accepts_only_16k_mono_s16() {
    let conforming = NamedTempFile::new().unwrap();
    write_wav(conforming.path(), 16_000, 1, 0.1);
    assert!(is_normalized_wav(conforming.path()));

    let wrong_rate = NamedTempFile::new().unwrap();
    write_wav(wrong_rate.path(), 44_100, 1, 0.1);
    assert!(!is_normalized_wav(wrong_rate.path()));

    let stereo = NamedTempFile::new().unwrap();
    write_wav(stereo.path(), 16_000, 2, 0.1);
    assert!(!is_normalized_wav(stereo.path()));

    assert!(!is_normalized_wav(Path::new("/nonexistent/file.wav")));
}

#[test]
fn wav_duration_ms_reads_clip_length() {
    let tmp = NamedTempFile::new().unwrap();
    write_wav(tmp.path(), 16_000, 1, 1.0);
    let ms = wav_duration_ms(tmp.path()).expect("duration");
    assert!((990..=1010).contains(&ms), "expected ~1000ms, got {ms}");

    let stereo = NamedTempFile::new().unwrap();
    write_wav(stereo.path(), 16_000, 2, 1.0);
    let ms = wav_duration_ms(stereo.path()).expect("stereo duration");
    assert_eq!(ms, 1000);

    assert!(wav_duration_ms(Path::new("/nonexistent/file.wav")).is_none());
}

#[test]
fn watchdog_budget_for_honors_policy() {
    let tmp = NamedTempFile::new().unwrap();
    write_wav(tmp.path(), 16_000, 1, 1.0);

    assert!(watchdog_budget_for(tmp.path(), &TimeoutPolicy::None).is_none());
    assert_eq!(
        watchdog_budget_for(
            tmp.path(),
            &TimeoutPolicy::Explicit(Duration::from_secs(42))
        ),
        Some(Duration::from_secs(42))
    );
    let budget = watchdog_budget_for(tmp.path(), &TimeoutPolicy::Interactive).unwrap();
    assert!(budget >= Duration::from_secs(180));
}

#[test]
fn effective_parakeet_audio_duration_ms_fallback_cases() {
    // Write a 1-second 16 kHz mono WAV.
    let tmp = NamedTempFile::new().unwrap();
    write_wav(tmp.path(), 16_000, 1, 1.0);

    // Sidecar reports a positive value — trust it.
    assert_eq!(
        effective_parakeet_audio_duration_ms(Some(5.0), tmp.path()),
        Some(5000)
    );

    // Sidecar reports zero — fall back to WAV header (~1000 ms).
    let from_zero = effective_parakeet_audio_duration_ms(Some(0.0), tmp.path())
        .expect("should fall back to WAV header");
    assert!(
        (990..=1010).contains(&from_zero),
        "expected ~1000 ms from WAV header, got {from_zero}"
    );

    // Sidecar absent — fall back to WAV header (~1000 ms).
    let from_none = effective_parakeet_audio_duration_ms(None, tmp.path())
        .expect("should fall back to WAV header");
    assert!(
        (990..=1010).contains(&from_none),
        "expected ~1000 ms from WAV header, got {from_none}"
    );

    // Sidecar absent + nonexistent path — returns None, no panic.
    assert_eq!(
        effective_parakeet_audio_duration_ms(None, Path::new("/nonexistent/file.wav")),
        None
    );
}
