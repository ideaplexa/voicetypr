//! One take's shadow VAD job, admitted through the parent's exit workers.
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use super::super::silero_vad::{self, Summary};
use super::super::speech_evidence::SpeechEvidenceClass;
use super::{prepare_watchdog, BUSY, WORKERS};

pub(super) struct Slot(&'static AtomicBool);
impl Slot {
    pub(super) fn acquire(busy: &'static AtomicBool) -> Option<Self> {
        busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(busy))
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub struct Observation {
    file: Option<File>,
    slot: Option<Slot>,
    status: &'static str,
    generation: u64,
    correlation: Option<(u64, String)>,
    gate_skipped: bool,
}

impl Observation {
    /// Open the original raw WAV before normalization/deletion. The OS handle,
    /// not a second audio copy or a path lease, survives unlink. No audio is saved.
    pub fn new(path: &Path, generation: u64, gate_skipped: bool) -> Self {
        let slot = Slot::acquire(&BUSY);
        let file = slot.as_ref().and_then(|_| File::open(path).ok());
        let status = if slot.is_none() {
            "busy"
        } else {
            "unavailable"
        };
        Self {
            file,
            slot,
            status,
            generation,
            gate_skipped,
            correlation: crate::observability::snapshot(generation)
                .and_then(|trace| Some((trace.consent_epoch()?, trace.id))),
        }
    }

    /// Called by the attempt finalizer, after outcome/delivery, never by CPAL.
    /// Return type is deliberately unit: the summary cannot influence dictation.
    pub fn finish(self, class: SpeechEvidenceClass, tail: super::super::tail_shadow::Context) {
        let tail = super::super::tail_shadow::inputs(self.generation, tail);
        if !prepare_watchdog() {
            return; // No native work without a ready exit watchdog.
        }
        let Some(worker) = WORKERS.enter() else {
            return;
        };
        let generation = self.generation;
        let correlation = self.correlation;
        let gate_skipped = self.gate_skipped;
        let report = std::sync::Arc::new(move |summary: Summary| {
            if WORKERS.stopping() {
                return;
            }
            let agreement = match summary.speech_detected() {
                Some(speech) if speech != gate_skipped => "agree",
                Some(_) => "disagree",
                None => "unknown",
            };
            let properties = vec![
                ("status", summary.status.into()),
                ("current_gate", class.as_str().into()),
                ("gate_skipped", u64::from(gate_skipped).into()),
                ("agreement", agreement.into()),
                ("runtime_ms", summary.runtime_ms.into()),
                ("frames", summary.frames.into()),
                ("analyzed_ms", summary.analyzed_ms.into()),
                ("speech_ms", summary.speech_ms.into()),
                (
                    "probability_mean_milli",
                    summary.probability_mean_milli.into(),
                ),
                (
                    "probability_max_milli",
                    summary.probability_max_milli.into(),
                ),
            ];
            log::info!(
                "VAD_SHADOW {}",
                serde_json::json!({
                    "summary": summary, "current_gate": class.as_str(),
                    "gate_skipped": gate_skipped, "agreement": agreement,
                })
            );
            let Some((epoch, trace_id)) = &correlation else {
                return;
            };
            crate::product_analytics::capture_with_trace(
                crate::product_analytics::ProductEvent::Observability {
                    name: "vad_shadow",
                    properties,
                },
                generation,
                Some(*epoch),
                Some(trace_id.clone()),
            );
        });
        let Some(file) = self.file else {
            report(Summary::skipped(self.status));
            if let Some(tail) = tail {
                super::super::tail_shadow::skip(tail, self.status);
            }
            return;
        };
        let slot = self.slot;
        let failed = report.clone();
        // Spawn failure drops the closure, closing the handle and releasing the slot.
        // No native error strings enter either telemetry or the log.
        if std::thread::Builder::new()
            .name("vad-shadow".into())
            .spawn(move || {
                let _worker = worker;
                let _slot = slot;
                if WORKERS.stopping() {
                    return;
                }
                let mut reader = BufReader::new(file);
                let summary = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    silero_vad::analyze(&mut reader, silero_vad::BUDGET)
                }))
                .unwrap_or_else(|_| Summary::skipped("unavailable"));
                report(summary);
                // Measured after the VAD summary, so its input and runtime are unchanged.
                if let Some(tail) = tail {
                    if !WORKERS.stopping() {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            super::super::tail_shadow::observe(tail, &mut reader, || {
                                WORKERS.stopping()
                            })
                        }));
                    }
                }
            })
            .is_err()
        {
            // The rejected spawn already dropped its lease. Re-enter so a
            // concurrent quit cannot tear analytics down during this report.
            if let Some(_worker) = WORKERS.enter() {
                failed(Summary::skipped("unavailable"));
            }
        }
    }
}
