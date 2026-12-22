use std::time::{Duration, Instant};

pub const VOICE_RMS_THRESHOLD: f32 = 0.005;
pub const DEAD_MIC_WARNING_AFTER: Duration = Duration::from_secs(2);
/// Digital-zero/dead-channel floor, strictly below room tone or audible speech.
pub const DEAD_MIC_RMS_FLOOR: f32 = 1e-5;
/// Continuous non-dead audio needed to prove the microphone is live (long
/// enough to ignore a single stray electrical blip, short enough that even a
/// brief quiet utterance disarms dead-mic warnings and flags audio observed).
pub const MIC_PROVEN_DURATION: Duration = Duration::from_millis(100);
pub const LONG_SILENCE_WARNING_AFTER: Duration = Duration::from_secs(60);
pub const SILENCE_TIMEOUT_AFTER: Duration = Duration::from_secs(300);
/// Minimum continuous above-threshold duration that counts as real voice.
/// Brief ambient blips must not flip a silent recording into the speech path.
pub const MIN_VOICE_DURATION: Duration = Duration::from_millis(300);

/// Stop rules for a capture that should end when the speaker stops talking
/// (the CLI's record --until-silence). The app's own recordings never set them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndOfSpeech {
    /// Silence after confirmed speech that ends the capture.
    pub silence_after: Duration,
    /// How long to wait for any speech before giving up.
    pub no_speech_after: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilenceDetectorEvent {
    Clear,
    DeadMicWarn,
    LongSilenceWarn,
    TimeoutWithSpeech,
    TimeoutNoSpeech,
}

impl SilenceDetectorEvent {
    #[inline]
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::TimeoutWithSpeech | Self::TimeoutNoSpeech)
    }
}

pub struct SilenceDetector {
    last_signal_time: Instant,
    last_event: SilenceDetectorEvent,
    speech_detected: bool,
    signal_observed: bool,
    voice_threshold: f32,
    dead_mic_warning_after: Duration,
    /// End of the most recent non-dead sample; the dead stretch is measured
    /// from here so sparse sampling matches continuous production frames.
    last_nondead_at: Instant,
    /// Start of the current continuous non-dead run, while one is building.
    nondead_run_start: Option<Instant>,
    /// The mic proved it works: non-dead input sustained for a full warning
    /// window. A working mic going quiet later is never a dead-mic warning.
    mic_proven: bool,
    /// The warning is a once-per-take nudge; it never re-fires after clearing.
    dead_mic_warned: bool,
    long_silence_warning_after: Duration,
    silence_timeout_after: Duration,
    voice_run_start: Option<Instant>,
    min_voice_duration: Duration,
    started_at: Instant,
    last_voice_time: Instant,
    end_of_speech: Option<EndOfSpeech>,
}

impl SilenceDetector {
    pub fn new() -> Self {
        Self::new_at(Instant::now())
    }

    pub fn update(&mut self, rms: f32) -> Option<SilenceDetectorEvent> {
        self.update_at(rms, Instant::now())
    }

    pub fn with_end_of_speech(mut self, end_of_speech: Option<EndOfSpeech>) -> Self {
        self.end_of_speech = end_of_speech;
        self
    }

    pub fn speech_detected(&self) -> bool {
        self.speech_detected
    }

    /// True once sustained real audio (even quiet speech below the speech
    /// latch) or confirmed voice has been observed on this take.
    pub fn audio_observed(&self) -> bool {
        self.speech_detected || self.mic_proven
    }

    fn new_at(now: Instant) -> Self {
        Self {
            last_signal_time: now,
            last_event: SilenceDetectorEvent::Clear,
            speech_detected: false,
            signal_observed: false,
            voice_threshold: VOICE_RMS_THRESHOLD,
            dead_mic_warning_after: DEAD_MIC_WARNING_AFTER,
            last_nondead_at: now,
            nondead_run_start: None,
            mic_proven: false,
            dead_mic_warned: false,
            long_silence_warning_after: LONG_SILENCE_WARNING_AFTER,
            silence_timeout_after: SILENCE_TIMEOUT_AFTER,
            voice_run_start: None,
            min_voice_duration: MIN_VOICE_DURATION,
            started_at: now,
            last_voice_time: now,
            end_of_speech: None,
        }
    }

    fn update_at(&mut self, rms: f32, now: Instant) -> Option<SilenceDetectorEvent> {
        if self.last_event.is_terminal() {
            return None;
        }

        // A warning for a dead input follows the continuous dead stretch
        // since the last non-dead sample. One stray blip must not suppress
        // the warning for the rest of the take, while any real positive signal
        // clears it live. Sustained non-dead input (>= MIC_PROVEN_DURATION)
        // proves the mic works and disarms the warning for the rest of the take.
        let dead_input = !rms.is_finite() || rms <= DEAD_MIC_RMS_FLOOR;
        let signal_present = rms.is_finite() && rms > 0.0;
        if dead_input {
            self.nondead_run_start = None;
        } else {
            self.last_nondead_at = now;
            let run_start = *self.nondead_run_start.get_or_insert(now);
            if now.saturating_duration_since(run_start) >= MIC_PROVEN_DURATION {
                self.mic_proven = true;
            }
        }
        let clear_dead_mic_warning =
            signal_present && self.last_event == SilenceDetectorEvent::DeadMicWarn;

        // Signal presence is deliberately separate from speech detection. Any
        // finite, positive RMS proves that the capture path is producing audio,
        // but only sustained above-threshold input may latch speech. Negative
        // values are invalid for RMS and are treated like other invalid input.
        if signal_present {
            self.signal_observed = true;
            // Below-threshold audio is not proof of silence. Keep both warning
            // and stop timers idle while any potentially useful audio arrives.
            self.last_signal_time = now;
        }

        if rms.is_finite() && rms > self.voice_threshold {
            let run_start = *self.voice_run_start.get_or_insert(now);
            if now.saturating_duration_since(run_start) >= self.min_voice_duration {
                self.speech_detected = true;
                self.last_voice_time = now;
                if self.last_event != SilenceDetectorEvent::Clear {
                    return self.emit_if_changed(SilenceDetectorEvent::Clear);
                }
                return None;
            }
        } else {
            self.voice_run_start = None;
        }

        if let Some(rules) = self.end_of_speech {
            // A voice run still building up to MIN_VOICE_DURATION is speech resuming.
            if self.speech_detected
                && self.voice_run_start.is_none()
                && now.saturating_duration_since(self.last_voice_time) >= rules.silence_after
            {
                return self.emit_if_changed(SilenceDetectorEvent::TimeoutWithSpeech);
            }
            if !self.speech_detected
                && now.saturating_duration_since(self.started_at) >= rules.no_speech_after
            {
                return self.emit_if_changed(SilenceDetectorEvent::TimeoutNoSpeech);
            }
        }

        if !self.speech_detected {
            let elapsed = now.saturating_duration_since(self.last_signal_time);
            if elapsed >= self.silence_timeout_after {
                let tier = if self.signal_observed {
                    // The speech-positive latch is intentionally conservative.
                    // Preserve uncertain captures rather than discarding them.
                    SilenceDetectorEvent::TimeoutWithSpeech
                } else {
                    SilenceDetectorEvent::TimeoutNoSpeech
                };
                return self.emit_if_changed(tier);
            }
            if clear_dead_mic_warning {
                return self.emit_if_changed(SilenceDetectorEvent::Clear);
            }
            if dead_input
                && !self.dead_mic_warned
                && !self.mic_proven
                && now.saturating_duration_since(self.last_nondead_at)
                    >= self.dead_mic_warning_after
            {
                self.dead_mic_warned = true;
                return self.emit_if_changed(SilenceDetectorEvent::DeadMicWarn);
            }
            return None;
        }

        let elapsed = now.saturating_duration_since(self.last_signal_time);
        let tier = if elapsed >= self.silence_timeout_after {
            SilenceDetectorEvent::TimeoutWithSpeech
        } else if elapsed >= self.long_silence_warning_after {
            SilenceDetectorEvent::LongSilenceWarn
        } else {
            SilenceDetectorEvent::Clear
        };
        self.emit_if_changed(tier)
    }

    fn emit_if_changed(&mut self, event: SilenceDetectorEvent) -> Option<SilenceDetectorEvent> {
        if self.last_event == event {
            return None;
        }
        self.last_event = event;
        Some(event)
    }
}

#[cfg(test)]
#[path = "silence_detector_tests.rs"]
mod tests;
