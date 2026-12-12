use std::sync::atomic::{AtomicU64, Ordering};

use super::ParakeetStreamHandle;

/// Per-take counts at the tap worker → sidecar queue boundary, in input i16
/// samples (before any resampling). The RT tap separately counts lost frames.
#[derive(Default)]
pub(super) struct StreamCoverage {
    pub language_applied: Option<String>,
    pub accepted_samples: AtomicU64,
    pub dropped_chunks: AtomicU64,
    pub dropped_samples: AtomicU64,
}

pub(super) struct StreamEnd {
    pub text: String,
    pub final_drained: bool,
}

/// Preview evidence only. Never log the transcript or use it for paste.
pub struct ParakeetStreamFinalReport {
    pub final_text: Option<String>,
    /// Effective sidecar hint (e.g. `nb-NO` or `auto`), not language detection.
    pub language_applied: Option<String>,
    pub accepted_samples: u64,
    pub dropped_chunks: u64,
    pub dropped_samples: u64,
    pub dropped_frames: u64,
    /// Sidecar confirmed drain after finalize; queue losses are independent.
    pub final_drained: bool,
}

impl ParakeetStreamFinalReport {
    /// Necessary for authority, never sufficient: paired WER is still required.
    pub fn has_complete_coverage(&self) -> bool {
        self.final_drained
            && self.accepted_samples > 0
            && self.dropped_frames == 0
            && self.dropped_chunks == 0
            && self.dropped_samples == 0
    }
}

impl ParakeetStreamHandle {
    /// The tap worker is the sole sender and has stopped submitting chunks
    /// before requesting this snapshot. No locks or waits on the send path.
    pub async fn finalize_report(&self, dropped_frames: u64) -> ParakeetStreamFinalReport {
        let end = self.finish().await.ok().filter(|end| end.final_drained);
        let report = ParakeetStreamFinalReport {
            final_drained: end.is_some(),
            final_text: end.map(|end| end.text),
            language_applied: self.coverage.language_applied.clone(),
            accepted_samples: self.coverage.accepted_samples.load(Ordering::Relaxed),
            dropped_chunks: self.coverage.dropped_chunks.load(Ordering::Relaxed),
            dropped_samples: self.coverage.dropped_samples.load(Ordering::Relaxed),
            dropped_frames,
        };
        if !report.has_complete_coverage() {
            log::warn!(
                "Parakeet preview incomplete: accepted_samples={} dropped_chunks={} dropped_samples={} dropped_frames={} final_drained={}",
                report.accepted_samples, report.dropped_chunks, report.dropped_samples,
                report.dropped_frames, report.final_drained
            );
        }
        report
    }
}
