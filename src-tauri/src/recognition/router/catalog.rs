use super::super::whisper_small_wer::FLEURS as WHISPER_FLEURS;
use super::measurements::WHISPER;
use super::types::{Gpu, Machine};
use crate::model_lifecycle::ModelLifecycle;
use crate::whisper::manager::{MULTILINGUAL_SMALL, MULTILINGUAL_SMALL_SIZE};

pub(super) fn english_only(engine: &str, model: &str) -> bool {
    crate::menu::languages::supported(model, engine, None)
        .iter()
        .all(|(code, _)| code == "en")
}

pub(super) fn speaks(engine: &str, model: &str, language: &str) -> bool {
    crate::menu::languages::supported(model, engine, None)
        .iter()
        .any(|(code, _)| code == language)
}

/// The full local catalog order for one machine, with each row's lifecycle:
/// Parakeet by (recommended, accuracy, speed, smaller), then Whisper by
/// (recommended, accuracy, smaller), or by speed first on a machine that runs
/// Whisper on the CPU.
fn local_order(machine: Machine) -> Vec<(&'static str, &'static str, ModelLifecycle)> {
    let (os, arch) = match machine {
        Machine::MacAppleSilicon { .. } => ("macos", "aarch64"),
        Machine::MacIntel => ("macos", "x86_64"),
        Machine::WindowsX64 { .. } => ("windows", "x86_64"),
        Machine::UnsupportedX86 => return Vec::new(),
        Machine::Other => ("other", "other"),
    };
    let mut parakeet = crate::parakeet::models::catalog_with_cpu(os, arch, || {
        if machine.allows_automatic_engine("parakeet") {
            Ok(())
        } else {
            Err("unsupported")
        }
    });
    parakeet.sort_by(|a, b| {
        b.recommended
            .cmp(&a.recommended)
            .then(b.accuracy_score.cmp(&a.accuracy_score))
            .then(b.speed_score.cmp(&a.speed_score))
            .then(a.estimated_size.cmp(&b.estimated_size))
    });
    let whisper_on_cpu = matches!(
        machine,
        Machine::MacIntel | Machine::WindowsX64 { gpu: Gpu::None, .. }
    );
    let mut whisper = WHISPER.to_vec();
    if matches!(machine, Machine::WindowsX64 { gpu: Gpu::None, .. }) {
        whisper.push((MULTILINGUAL_SMALL, false, 7, 6, MULTILINGUAL_SMALL_SIZE));
    }
    whisper.sort_by(|a, b| {
        let first = b.1.cmp(&a.1);
        let rest = if whisper_on_cpu {
            b.2.cmp(&a.2).then(b.3.cmp(&a.3))
        } else {
            b.3.cmp(&a.3)
        };
        first
            .then(rest)
            .then((a.0 == MULTILINGUAL_SMALL).cmp(&(b.0 == MULTILINGUAL_SMALL)))
            .then(a.4.cmp(&b.4))
    });
    parakeet
        .into_iter()
        .filter(|m| machine.allows_automatic_model("parakeet", m.id))
        .map(|m| ("parakeet", m.id, m.lifecycle))
        .chain(whisper.into_iter().map(|w| {
            (
                "whisper",
                w.0,
                crate::whisper::manager::lifecycle_for(w.0, os, arch),
            )
        }))
        .collect()
}

/// The order today's auto-select uses, limited to active rows. Leaving-soon
/// and retired models are never recommended or offered for download.
pub(super) fn todays_order(machine: Machine) -> Vec<(&'static str, &'static str)> {
    local_order(machine)
        .into_iter()
        .filter(|(_, _, lifecycle)| lifecycle.is_active())
        .map(|(engine, model, _)| (engine, model))
        .collect()
}

/// Leaving-soon and retired rows in today's order. The router only runs one
/// as an already-downloaded fallback, never recommends or offers it.
pub(super) fn retiring_order(machine: Machine) -> Vec<(&'static str, &'static str)> {
    local_order(machine)
        .into_iter()
        .filter(|(_, _, lifecycle)| !lifecycle.is_active())
        .map(|(engine, model, _)| (engine, model))
        .collect()
}

pub(super) const MAX_RECOMMENDED_WER: f32 = 30.0;
const SMALL_WER_MARGIN: f32 = 9.0;

pub(super) fn qualifies(wer: Option<f32>, ceiling: f32) -> bool {
    wer.is_some_and(|wer| wer <= ceiling)
}

pub(super) fn whisper_wer(language: &str) -> (Option<f32>, Option<f32>) {
    WHISPER_FLEURS
        .iter()
        .find_map(|&(code, small, large_v2)| (code == language).then_some((small, large_v2)))
        .unwrap_or_default()
}

pub(super) fn small_meets_cutoff(language: &str) -> bool {
    qualifies(
        whisper_wer(language).0,
        MAX_RECOMMENDED_WER - SMALL_WER_MARGIN,
    )
}

pub(super) fn small_may_be_auto_selected(machine: Machine, language: &str) -> bool {
    !matches!(machine, Machine::WindowsX64 { gpu: Gpu::None, .. }) || small_meets_cutoff(language)
}

/// Keep an explicit ID so execution can report its own eligibility error.
/// Never silently fall back to another unsupported model.
pub(in crate::recognition) fn retain_whisper_candidates(
    machine: Machine,
    downloaded: &mut Vec<String>,
    selected: &str,
    language: &str,
) {
    let supported = machine.allows_automatic_engine("whisper");
    downloaded.retain(|name| {
        name == selected
            || (supported
                && (name != MULTILINGUAL_SMALL || small_may_be_auto_selected(machine, language)))
    });
}
