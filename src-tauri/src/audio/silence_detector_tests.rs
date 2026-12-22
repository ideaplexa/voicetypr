use super::*;

const SILENT: f32 = 0.0;
const QUIET_SIGNAL: f32 = 0.0029;
const SPEECH: f32 = VOICE_RMS_THRESHOLD + 0.001;

fn t0() -> Instant {
    Instant::now()
}

fn confirm_speech(detector: &mut SilenceDetector, start: Instant) -> Instant {
    detector.update_at(SPEECH, start);
    let confirmed = start + MIN_VOICE_DURATION;
    detector.update_at(SPEECH, confirmed);
    confirmed
}

const RULES: EndOfSpeech = EndOfSpeech {
    silence_after: Duration::from_secs(2),
    no_speech_after: Duration::from_secs(30),
};

#[test]
fn end_of_speech_stops_after_silence_following_speech() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start).with_end_of_speech(Some(RULES));
    let spoke = confirm_speech(&mut detector, start);
    // A quiet but live mic is still silence once speech has been heard.
    assert_eq!(
        detector.update_at(QUIET_SIGNAL, spoke + Duration::from_millis(1_900)),
        None
    );
    let spoke_again = confirm_speech(&mut detector, spoke + Duration::from_millis(1_950));
    assert_eq!(
        detector.update_at(QUIET_SIGNAL, spoke_again + Duration::from_millis(1_900)),
        None
    );
    assert_eq!(
        detector.update_at(QUIET_SIGNAL, spoke_again + RULES.silence_after),
        Some(SilenceDetectorEvent::TimeoutWithSpeech)
    );
    assert_eq!(
        detector.update_at(SPEECH, spoke_again + Duration::from_secs(5)),
        None
    );
}

#[test]
fn end_of_speech_waits_for_speech_that_resumes_just_before_the_deadline() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start).with_end_of_speech(Some(RULES));
    let spoke = confirm_speech(&mut detector, start);
    let mut now = spoke + Duration::from_millis(1_900);
    while now <= spoke + Duration::from_millis(2_400) {
        assert_eq!(detector.update_at(SPEECH, now), None);
        now += Duration::from_millis(10);
    }
    assert_eq!(
        detector.update_at(QUIET_SIGNAL, now + Duration::from_secs(1)),
        None
    );
    assert_eq!(
        detector.update_at(QUIET_SIGNAL, now + RULES.silence_after),
        Some(SilenceDetectorEvent::TimeoutWithSpeech)
    );
}

#[test]
fn end_of_speech_gives_up_when_nobody_speaks() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start).with_end_of_speech(Some(RULES));
    assert_eq!(
        detector.update_at(QUIET_SIGNAL, start + Duration::from_secs(29)),
        None
    );
    assert_eq!(
        detector.update_at(QUIET_SIGNAL, start + RULES.no_speech_after),
        Some(SilenceDetectorEvent::TimeoutNoSpeech)
    );
}

#[test]
fn app_recordings_keep_running_through_short_silences() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);
    let spoke = confirm_speech(&mut detector, start);
    assert_eq!(
        detector.update_at(QUIET_SIGNAL, spoke + Duration::from_secs(30)),
        None
    );
    assert!(!detector
        .update_at(QUIET_SIGNAL, spoke + Duration::from_secs(120))
        .is_some_and(SilenceDetectorEvent::is_terminal));
}

#[test]
fn starts_clear_without_speech_before_threshold() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);

    assert_eq!(detector.update_at(SILENT, start), None);
    assert_eq!(
        detector.update_at(SILENT, start + Duration::from_millis(1_900)),
        None
    );
    assert!(!detector.speech_detected);
}

#[test]
fn dead_mic_warns_once_after_two_seconds() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);

    assert_eq!(
        detector.update_at(SILENT, start + DEAD_MIC_WARNING_AFTER),
        Some(SilenceDetectorEvent::DeadMicWarn)
    );
    assert_eq!(
        detector.update_at(SILENT, start + Duration::from_secs(15)),
        None
    );
    assert_eq!(
        detector.update_at(SILENT, start + Duration::from_secs(30)),
        None
    );
}

#[test]
fn threshold_equal_to_voice_threshold_is_not_speech() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);

    assert_eq!(
        detector.update_at(VOICE_RMS_THRESHOLD, start + Duration::from_secs(1)),
        None
    );
    assert!(!detector.speech_detected);
}

#[test]
fn single_frame_is_not_speech_but_sustained_voice_is() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);

    assert_eq!(
        detector.update_at(SPEECH, start + Duration::from_secs(1)),
        None
    );
    assert!(!detector.speech_detected);

    assert_eq!(
        detector.update_at(SPEECH, start + Duration::from_secs(1) + MIN_VOICE_DURATION),
        None
    );
    assert!(detector.speech_detected);
}

#[test]
fn brief_noise_blip_does_not_count_as_speech_but_is_retained() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);

    assert_eq!(
        detector.update_at(SPEECH, start + Duration::from_secs(1)),
        None
    );
    assert_eq!(
        detector.update_at(SILENT, start + Duration::from_millis(1_050)),
        None
    );
    assert!(!detector.speech_detected);
    assert_eq!(
        detector.update_at(
            SILENT,
            start + Duration::from_secs(1) + SILENCE_TIMEOUT_AFTER
        ),
        Some(SilenceDetectorEvent::TimeoutWithSpeech)
    );
}

#[test]
fn intermittent_blips_do_not_latch_speech_but_are_retained_at_timeout() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);

    for secs in [3u64, 12, 25, 40, 55] {
        detector.update_at(SPEECH, start + Duration::from_secs(secs));
        detector.update_at(
            SILENT,
            start + Duration::from_secs(secs) + Duration::from_millis(50),
        );
        assert!(!detector.speech_detected);
    }

    assert_eq!(
        detector.update_at(
            SILENT,
            start + Duration::from_secs(55) + SILENCE_TIMEOUT_AFTER
        ),
        Some(SilenceDetectorEvent::TimeoutWithSpeech)
    );
}

#[test]
fn report_level_quiet_input_never_warns_and_is_transcribed_at_timeout() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);

    for secs in [1u64, 10, 30, 120, 299] {
        assert_eq!(
            detector.update_at(QUIET_SIGNAL, start + Duration::from_secs(secs)),
            None
        );
    }
    assert!(!detector.speech_detected);
    assert_eq!(
        detector.update_at(SILENT, start + SILENCE_TIMEOUT_AFTER),
        None
    );
    assert_eq!(
        detector.update_at(SILENT, start + Duration::from_secs(598)),
        None
    );
    assert_eq!(
        detector.update_at(SILENT, start + Duration::from_secs(599)),
        Some(SilenceDetectorEvent::TimeoutWithSpeech)
    );
}

#[test]
fn quiet_input_does_not_time_out_while_audio_is_still_arriving() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);
    for secs in [1, 10, 299, 300, 301, 600] {
        assert_eq!(
            detector.update_at(QUIET_SIGNAL, start + Duration::from_secs(secs)),
            None
        );
    }
    assert!(!detector.speech_detected());
}

#[test]
fn quiet_input_after_speech_prevents_false_silence_warning() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);
    let voiced = confirm_speech(&mut detector, start);
    for secs in [59, 60, 299, 300] {
        assert_eq!(
            detector.update_at(QUIET_SIGNAL, voiced + Duration::from_secs(secs)),
            None
        );
    }
    assert!(detector.speech_detected());
}

#[test]
fn dead_mic_warning_clears_live_when_real_signal_arrives() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);
    assert_eq!(
        detector.update_at(SILENT, start + DEAD_MIC_WARNING_AFTER),
        Some(SilenceDetectorEvent::DeadMicWarn)
    );
    assert_eq!(
        detector.update_at(0.001, start + Duration::from_millis(2_100)),
        Some(SilenceDetectorEvent::Clear)
    );
    assert!(!detector.speech_detected());
}

#[test]
fn a_stray_blip_does_not_latch_away_the_dead_mic_warning() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);
    assert_eq!(detector.update_at(SILENT, start), None);
    assert_eq!(
        detector.update_at(0.001, start + Duration::from_secs(1)),
        None
    );
    assert_eq!(
        detector.update_at(SILENT, start + Duration::from_millis(2_900)),
        None
    );
    assert_eq!(
        detector.update_at(SILENT, start + Duration::from_secs(3)),
        Some(SilenceDetectorEvent::DeadMicWarn)
    );
}

#[test]
fn quiet_real_signal_never_triggers_the_dead_mic_warning() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);
    for millis in [1_000, 2_000, 3_000, 10_000] {
        assert_eq!(
            detector.update_at(0.001, start + Duration::from_millis(millis)),
            None
        );
    }
    assert!(!detector.speech_detected());
}

#[test]
fn quiet_signal_clears_dead_mic_warning_without_latching_speech() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);

    assert_eq!(
        detector.update_at(SILENT, start + DEAD_MIC_WARNING_AFTER),
        Some(SilenceDetectorEvent::DeadMicWarn)
    );
    assert_eq!(
        detector.update_at(QUIET_SIGNAL, start + Duration::from_secs(11)),
        Some(SilenceDetectorEvent::Clear)
    );
    assert!(!detector.speech_detected);
    assert_eq!(
        detector.update_at(SILENT, start + Duration::from_secs(20)),
        None
    );
}

#[test]
fn invalid_rms_is_not_signal_or_speech() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);

    assert_eq!(
        detector.update_at(f32::NAN, start + Duration::from_secs(1)),
        None
    );
    assert_eq!(
        detector.update_at(f32::INFINITY, start + DEAD_MIC_WARNING_AFTER),
        Some(SilenceDetectorEvent::DeadMicWarn)
    );
    detector.update_at(f32::NEG_INFINITY, start + Duration::from_secs(3));
    detector.update_at(-0.001, start + Duration::from_secs(4));
    assert!(!detector.speech_detected);
    assert_eq!(
        detector.update_at(SILENT, start + SILENCE_TIMEOUT_AFTER),
        Some(SilenceDetectorEvent::TimeoutNoSpeech)
    );
}

#[test]
fn dead_mic_warning_clears_when_sustained_speech_arrives() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);

    assert_eq!(
        detector.update_at(SILENT, start + DEAD_MIC_WARNING_AFTER),
        Some(SilenceDetectorEvent::DeadMicWarn)
    );
    assert_eq!(
        detector.update_at(SPEECH, start + Duration::from_secs(12)),
        Some(SilenceDetectorEvent::Clear)
    );
    assert_eq!(
        detector.update_at(SPEECH, start + Duration::from_secs(12) + MIN_VOICE_DURATION),
        None
    );
    assert!(detector.speech_detected);
}

#[test]
fn post_speech_long_silence_warns_once_after_threshold() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);
    let voiced = confirm_speech(&mut detector, start + Duration::from_secs(1));

    assert_eq!(
        detector.update_at(SILENT, voiced + Duration::from_secs(9)),
        None
    );
    assert_eq!(
        detector.update_at(SILENT, voiced + LONG_SILENCE_WARNING_AFTER),
        Some(SilenceDetectorEvent::LongSilenceWarn)
    );
    assert_eq!(
        detector.update_at(SILENT, voiced + Duration::from_secs(90)),
        None
    );
}

#[test]
fn long_silence_warning_clears_when_sustained_speech_resumes() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);
    let voiced = confirm_speech(&mut detector, start + Duration::from_secs(1));

    assert_eq!(
        detector.update_at(SILENT, voiced + LONG_SILENCE_WARNING_AFTER),
        Some(SilenceDetectorEvent::LongSilenceWarn)
    );
    assert_eq!(
        detector.update_at(SPEECH, voiced + Duration::from_secs(70)),
        Some(SilenceDetectorEvent::Clear)
    );
    assert_eq!(
        detector.update_at(
            SPEECH,
            voiced + Duration::from_secs(70) + MIN_VOICE_DURATION
        ),
        None
    );
}

#[test]
fn post_speech_timeout_emits_timeout_with_speech_once_after_timeout() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);
    let voiced = confirm_speech(&mut detector, start + Duration::from_secs(1));

    assert_eq!(
        detector.update_at(SILENT, voiced + SILENCE_TIMEOUT_AFTER),
        Some(SilenceDetectorEvent::TimeoutWithSpeech)
    );
    assert_eq!(
        detector.update_at(
            SILENT,
            voiced + SILENCE_TIMEOUT_AFTER + Duration::from_secs(1)
        ),
        None
    );
}

#[test]
fn no_speech_timeout_emits_timeout_no_speech_once_after_timeout() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);

    assert_eq!(
        detector.update_at(SILENT, start + SILENCE_TIMEOUT_AFTER),
        Some(SilenceDetectorEvent::TimeoutNoSpeech)
    );
    assert_eq!(
        detector.update_at(
            SILENT,
            start + SILENCE_TIMEOUT_AFTER + Duration::from_secs(1)
        ),
        None
    );
}

#[test]
fn terminal_event_is_final_and_never_clears_after_late_speech() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);

    assert_eq!(
        detector.update_at(SILENT, start + SILENCE_TIMEOUT_AFTER),
        Some(SilenceDetectorEvent::TimeoutNoSpeech)
    );
    assert_eq!(
        detector.update_at(
            SPEECH,
            start + SILENCE_TIMEOUT_AFTER + Duration::from_secs(1)
        ),
        None
    );
}
#[test]
fn speech_detected_remains_latched_after_trailing_silence() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);
    let voiced = confirm_speech(&mut detector, start + Duration::from_secs(1));
    assert!(detector.speech_detected());

    detector.update_at(SILENT, voiced + LONG_SILENCE_WARNING_AFTER);
    assert!(detector.speech_detected());
}

#[test]
fn brief_quiet_utterance_proves_mic_and_prevents_false_dead_mic_warning() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);
    let quiet = 0.003; // below VOICE_RMS_THRESHOLD (0.005), well above DEAD_MIC_RMS_FLOOR

    for step in 0..=5 {
        assert_eq!(
            detector.update_at(quiet, start + Duration::from_millis(step * 100)),
            None
        );
    }
    assert!(!detector.speech_detected());
    assert!(detector.audio_observed());

    // Followed by 2+ seconds of digital silence must NOT falsely warn DeadMicWarn.
    assert_eq!(
        detector.update_at(
            SILENT,
            start
                + Duration::from_millis(500)
                + DEAD_MIC_WARNING_AFTER
                + Duration::from_millis(500)
        ),
        None
    );
}

#[test]
fn tiny_positive_signal_clears_active_dead_mic_warning() {
    let start = t0();
    let mut detector = SilenceDetector::new_at(start);
    assert_eq!(
        detector.update_at(SILENT, start + DEAD_MIC_WARNING_AFTER),
        Some(SilenceDetectorEvent::DeadMicWarn)
    );
    assert_eq!(
        detector.update_at(
            1e-6,
            start + DEAD_MIC_WARNING_AFTER + Duration::from_millis(100)
        ),
        Some(SilenceDetectorEvent::Clear)
    );
}
