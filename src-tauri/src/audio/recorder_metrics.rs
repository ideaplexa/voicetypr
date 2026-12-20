use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaptureAudioMetrics {
    pub sample_count: u64,
    pub start_to_first_audio_ms: Option<u64>,
    pub duration_ms: u64,
    pub rms: f64,
    pub peak: f32,
    /// Highest single-callback (window) RMS seen during the capture. A short
    /// quiet word inside a long silent capture keeps the aggregate RMS low
    /// but pushes this well above room tone — the no-speech gate's guard
    /// against deleting real speech.
    pub max_window_rms: f32,
    /// How many milliseconds of audio sat in callback windows above the
    /// no-speech floor. Real speech spans >= tens of ms above it; a mic
    /// wake-up pop or click is a few ms. Duration — not callback count —
    /// so the discriminator is independent of the device buffer size.
    pub ms_above_rms_floor: u64,
    /// How many callback windows exceeded the no-speech floor (telemetry
    /// only; decisions use `ms_above_rms_floor`).
    pub windows_above_rms_floor: u32,
    pub sample_rate: u32,
    pub channels: u16,
    pub speech_detected: bool,
    pub post_roll_ms: u64,
    pub post_roll_interrupted: bool,
    /// A callback exceeded the silence detector's voice level during post-roll.
    pub post_roll_speech_detected: bool,
    /// Interleaved samples captured when the stop arrived and post-roll began,
    /// read on the recorder thread, never in the callback. `None` before a stop.
    pub samples_at_post_roll_start: Option<u64>,
}

pub(super) const SPEECH_EVIDENCE_WINDOW_MS: u64 = 5;

#[derive(Debug)]
pub(super) struct CaptureMetricsAccumulator {
    pub(super) sample_count: AtomicU64,
    pub(super) start_to_first_audio_ms: AtomicU64,
    pub(super) sum_squares_bits: AtomicU64,
    pub(super) peak_bits: AtomicU32,
    pub(super) max_window_rms_bits: AtomicU32,
    pub(super) evidence_window_samples: u64,
    pub(super) evidence_window_sum_squares_bits: AtomicU64,
    pub(super) evidence_window_sample_count: AtomicU64,
    pub(super) samples_above_rms_floor: AtomicU64,
    pub(super) windows_above_rms_floor: AtomicU32,
    pub(super) post_roll_active: AtomicBool,
    pub(super) post_roll_speech_detected: AtomicBool,
    pub(super) post_roll_ms: AtomicU64,
    pub(super) post_roll_interrupted: AtomicBool,
    pub(super) samples_at_post_roll_start: AtomicU64,
}

impl CaptureMetricsAccumulator {
    pub(super) fn new(sample_rate: u32, channels: u16) -> Self {
        let frames_per_window = u64::from(sample_rate.max(1))
            .saturating_mul(SPEECH_EVIDENCE_WINDOW_MS)
            .checked_div(1000)
            .unwrap_or(0)
            .max(1);
        Self {
            sample_count: AtomicU64::new(0),
            start_to_first_audio_ms: AtomicU64::new(u64::MAX),
            sum_squares_bits: AtomicU64::new(0),
            peak_bits: AtomicU32::new(0),
            max_window_rms_bits: AtomicU32::new(0),
            evidence_window_samples: frames_per_window.saturating_mul(u64::from(channels.max(1))),
            evidence_window_sum_squares_bits: AtomicU64::new(0),
            evidence_window_sample_count: AtomicU64::new(0),
            samples_above_rms_floor: AtomicU64::new(0),
            windows_above_rms_floor: AtomicU32::new(0),
            post_roll_active: AtomicBool::new(false),
            post_roll_speech_detected: AtomicBool::new(false),
            post_roll_ms: AtomicU64::new(0),
            post_roll_interrupted: AtomicBool::new(false),
            samples_at_post_roll_start: AtomicU64::new(u64::MAX),
        }
    }

    /// Observe one CPAL callback buffer and return its RMS. Recording-wide
    /// metrics and fixed 10ms evidence windows share this single sample traversal.
    pub(super) fn observe(&self, samples: &[f32]) -> f32 {
        let mut callback_sum_squares = 0.0f32;
        let mut aggregate_sum_squares = 0.0f64;
        let mut peak = 0.0f32;
        let mut evidence_sum_squares = f64::from_bits(
            self.evidence_window_sum_squares_bits
                .load(Ordering::Relaxed),
        );
        let mut evidence_sample_count = self.evidence_window_sample_count.load(Ordering::Relaxed);
        let mut samples_above_floor = 0u64;
        let mut windows_above_floor = 0u32;

        for &sample in samples {
            callback_sum_squares += sample * sample;
            let sample_f64 = sample as f64;
            let sample_square = sample_f64 * sample_f64;
            aggregate_sum_squares += sample_square;
            peak = peak.max(sample.abs());

            evidence_sum_squares += sample_square;
            evidence_sample_count += 1;
            if evidence_sample_count == self.evidence_window_samples {
                let evidence_rms =
                    (evidence_sum_squares / evidence_sample_count as f64).sqrt() as f32;
                if evidence_rms > crate::audio::speech_evidence::NO_SPEECH_WINDOW_RMS_FLOOR {
                    samples_above_floor = samples_above_floor.saturating_add(evidence_sample_count);
                    windows_above_floor = windows_above_floor.saturating_add(1);
                }
                evidence_sum_squares = 0.0;
                evidence_sample_count = 0;
            }
        }

        // Bit-exact legacy formula (including NaN on empty slices) — the
        // silence-detector threshold math depends on these bits.
        let window_rms = (callback_sum_squares / samples.len() as f32).sqrt();
        if self.post_roll_active.load(Ordering::SeqCst)
            && window_rms > crate::audio::silence_detector::VOICE_RMS_THRESHOLD
        {
            self.post_roll_speech_detected.store(true, Ordering::SeqCst);
        }
        if !samples.is_empty() {
            self.sample_count
                .fetch_add(samples.len() as u64, Ordering::Relaxed);
            atomic_add_f64(&self.sum_squares_bits, aggregate_sum_squares);
            atomic_max_f32(&self.peak_bits, peak);
            atomic_max_f32(&self.max_window_rms_bits, window_rms);
            self.evidence_window_sum_squares_bits
                .store(evidence_sum_squares.to_bits(), Ordering::Relaxed);
            self.evidence_window_sample_count
                .store(evidence_sample_count, Ordering::Relaxed);
            self.samples_above_rms_floor
                .fetch_add(samples_above_floor, Ordering::Relaxed);
            self.windows_above_rms_floor
                .fetch_add(windows_above_floor, Ordering::Relaxed);
        }
        window_rms
    }

    pub(super) fn snapshot(
        &self,
        sample_rate: u32,
        channels: u16,
        speech_detected: bool,
    ) -> CaptureAudioMetrics {
        let sample_count = self.sample_count.load(Ordering::Relaxed);
        let sum_squares = f64::from_bits(self.sum_squares_bits.load(Ordering::Relaxed));
        let frames = sample_count / u64::from(channels.max(1));
        let duration_ms = frames
            .saturating_mul(1000)
            .checked_div(u64::from(sample_rate.max(1)))
            .unwrap_or(0);
        let rms = if sample_count == 0 {
            0.0
        } else {
            (sum_squares / sample_count as f64).sqrt()
        };

        let mut samples_above = self.samples_above_rms_floor.load(Ordering::Relaxed);
        let mut windows_above = self.windows_above_rms_floor.load(Ordering::Relaxed);
        let partial_sample_count = self.evidence_window_sample_count.load(Ordering::Relaxed);
        if partial_sample_count > 0 {
            let partial_sum_squares = f64::from_bits(
                self.evidence_window_sum_squares_bits
                    .load(Ordering::Relaxed),
            );
            let partial_rms = (partial_sum_squares / partial_sample_count as f64).sqrt() as f32;
            if partial_rms > crate::audio::speech_evidence::NO_SPEECH_WINDOW_RMS_FLOOR {
                samples_above = samples_above.saturating_add(partial_sample_count);
                windows_above = windows_above.saturating_add(1);
            }
        }
        let above_frames = samples_above / u64::from(channels.max(1));
        let rate = u64::from(sample_rate.max(1));
        let ms_above_rms_floor = above_frames
            .saturating_mul(1000)
            .saturating_add(rate.saturating_sub(1))
            .checked_div(rate)
            .unwrap_or(0);

        CaptureAudioMetrics {
            sample_count,
            start_to_first_audio_ms: match self.start_to_first_audio_ms.load(Ordering::Relaxed) {
                u64::MAX => None,
                ms => Some(ms),
            },
            duration_ms,
            rms,
            peak: f32::from_bits(self.peak_bits.load(Ordering::Relaxed)),
            max_window_rms: f32::from_bits(self.max_window_rms_bits.load(Ordering::Relaxed)),
            ms_above_rms_floor,
            windows_above_rms_floor: windows_above,
            sample_rate,
            channels,
            speech_detected,
            post_roll_ms: self.post_roll_ms.load(Ordering::SeqCst),
            post_roll_interrupted: self.post_roll_interrupted.load(Ordering::SeqCst),
            post_roll_speech_detected: self.post_roll_speech_detected.load(Ordering::SeqCst),
            samples_at_post_roll_start: match self.samples_at_post_roll_start.load(Ordering::SeqCst)
            {
                u64::MAX => None,
                samples => Some(samples),
            },
        }
    }
}

#[cfg(test)]
impl Default for CaptureMetricsAccumulator {
    fn default() -> Self {
        Self::new(100, 1)
    }
}

pub(super) fn atomic_add_f64(target: &AtomicU64, value: f64) {
    let mut current = target.load(Ordering::Relaxed);
    loop {
        let next = (f64::from_bits(current) + value).to_bits();
        match target.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(observed) => current = observed,
        }
    }
}

pub(super) fn atomic_max_f32(target: &AtomicU32, value: f32) {
    let mut current = target.load(Ordering::Relaxed);
    while value > f32::from_bits(current) {
        match target.compare_exchange_weak(
            current,
            value.to_bits(),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return,
            Err(observed) => current = observed,
        }
    }
}

pub(super) fn finish_capture(
    last_capture_metrics: &Mutex<Option<CaptureAudioMetrics>>,
    metrics: CaptureAudioMetrics,
    writer_result: Result<(), String>,
    device_error: Option<String>,
) -> Result<(), String> {
    if let Ok(mut guard) = last_capture_metrics.lock() {
        *guard = Some(metrics);
    }
    writer_result?;
    if let Some(error) = device_error {
        return Err(error);
    }
    Ok(())
}
