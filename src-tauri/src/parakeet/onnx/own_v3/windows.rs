use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use rust_speech_cpu::{
    BiasOptions, CompactW7Options, Error, Model, Vocabulary, ENCODER_FRAME_SECONDS,
};
use tauri::AppHandle;
use tauri_plugin_store::StoreExt;

use super::{
    manifest, policy, verify_package, BiasCache, BiasList, BiasReport, Outcome, Pilot, BUNDLE,
    MAX_BIAS_WORDS, SOURCE,
};
use crate::parakeet::download::{self, DownloadRequest, Manifest};
use crate::parakeet::onnx::download::{
    own_u8_v3_manifest, published_own_u8_v3_manifest, MODEL_ID, V3,
};
use crate::parakeet::onnx::slot::{self, Output, Word};

pub(crate) fn enabled(app: &AppHandle, model: &str) -> bool {
    crate::release_channel::IS_PRERELEASE_BUILD
        && model == MODEL_ID
        && app
            .store("settings")
            .ok()
            .is_some_and(|store| crate::commands::settings::load_own_parakeet_v3(&store))
}

/// The hidden vocabulary-bias opt-in; it only matters on own-runtime takes.
pub(crate) fn bias_enabled(app: &AppHandle) -> bool {
    app.store("settings")
        .ok()
        .is_some_and(|store| crate::commands::settings::load_parakeet_vocabulary_bias(&store))
}

pub(crate) fn candidate(app: &AppHandle, model: &str) -> Pilot {
    policy(
        crate::release_channel::IS_PRERELEASE_BUILD,
        model,
        enabled(app, model),
        || Model::require_cpu().is_ok(),
    )
}

pub(crate) struct WindowsPilot {
    pub own: PathBuf,
    ort: [(PathBuf, Option<Manifest<'static>>); 2],
}

impl WindowsPilot {
    pub(crate) fn new(root: &Path) -> Self {
        let local_comparator = own_u8_v3_manifest();
        Self {
            own: download::model_directory(root, manifest().model),
            ort: [
                (
                    download::model_directory(root, local_comparator.model),
                    Some(local_comparator),
                ),
                (V3.directory(root), published_own_u8_v3_manifest()),
            ],
        }
    }

    /// Every folder a V3 take may have loaded its model from.
    pub(crate) fn directories(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.own).chain(self.ort.iter().map(|(directory, _)| directory))
    }

    pub(crate) fn quick_check(&self) -> bool {
        let own = manifest();
        download::is_downloaded(&self.own, own.revision, own.files)
            && self.ort.iter().any(|(directory, expected)| {
                expected.is_some_and(|expected| {
                    download::is_downloaded(directory, expected.revision, expected.files)
                })
            })
    }

    pub(crate) async fn verify_comparator(&self, cancel: &AtomicBool) -> Option<PathBuf> {
        for (directory, expected) in &self.ort {
            if let Some(expected) = expected {
                if verify_package(directory, expected, cancel).await {
                    return Some(directory.clone());
                }
            }
        }
        None
    }

    pub(crate) fn comparator_loaded(
        &self,
        session: &crate::parakeet::onnx::session::OnnxSession,
    ) -> Option<PathBuf> {
        self.ort.iter().find_map(|(directory, expected)| {
            let expected = expected.as_ref()?;
            (session.is_loaded(directory)
                && download::is_downloaded(directory, expected.revision, expected.files))
            .then(|| directory.clone())
        })
    }

    pub(crate) async fn verify_own(&self, cancel: &AtomicBool) -> bool {
        verify_package(&self.own, &manifest(), cancel).await
    }

    pub(crate) async fn install_if_published(
        root: &Path,
        client: &reqwest::Client,
        session: &crate::parakeet::onnx::session::OnnxSession,
        cancel: std::sync::Arc<AtomicBool>,
    ) {
        let Some(source) = SOURCE else { return };
        let descriptor = manifest();
        let directory = download::model_directory(root, descriptor.model);
        let _ = download::download(
            DownloadRequest {
                client,
                root,
                manifest: &descriptor,
                operation_lock: &crate::parakeet::onnx::MODEL_OPERATION_LOCK,
                gate: &crate::parakeet::onnx::LOCAL_MODEL_GATE,
                cancel: cancel.clone(),
                stall: download::STALL,
            },
            |name| source.file_url(name),
            session.unload_if_holding(&directory, &cancel),
            |_, _| {},
        )
        .await;
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Placement {
    pub pinned: bool,
    pub workers: u32,
}

pub(in crate::parakeet::onnx) struct OwnModel {
    model: Model,
    vocabularies: BiasCache<Vocabulary>,
    bias: Option<BiasOptions>,
    take: BiasReport,
}

impl OwnModel {
    pub(in crate::parakeet::onnx) fn bias_report(&self) -> BiasReport {
        self.take
    }

    pub(in crate::parakeet::onnx) fn placement(&self) -> Placement {
        let info = self.model.worker_pool_info();
        Placement {
            pinned: info.pinned,
            workers: info.workers,
        }
    }
}

impl slot::Model for OwnModel {
    fn transcribe_chunk(&mut self, samples: &[f32]) -> Result<Output, String> {
        self.transcribe_chunk_with_cancel(samples, &|| false)
    }

    fn use_vocabulary(&mut self, list: Option<&BiasList>) {
        self.take = BiasReport::default();
        self.bias = list.map(|list| {
            let model = &self.model;
            let compiled = self
                .vocabularies
                .compiled(list, |words| model.vocabulary(words));
            self.take.words = u32::try_from(compiled.len()).unwrap_or(u32::MAX);
            self.take.dropped = list.dropped();
            let settings = list.settings();
            BiasOptions {
                token_bonus: settings.token_bonus,
                acoustic_floor: settings.acoustic_floor,
                max_branches: 2,
            }
        });
    }

    fn transcribe_chunk_with_cancel(
        &mut self,
        samples: &[f32],
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<Output, String> {
        let vocabulary = self.vocabularies.current();
        let result = match (self.bias, vocabulary) {
            (Some(options), Some(vocabulary)) if !vocabulary.is_empty() => self
                .model
                .transcribe_compact_biased(samples, vocabulary, options, cancelled)
                .map(|(output, stats)| {
                    self.take.started = self.take.started.saturating_add(stats.branches_started);
                    self.take.accepted = self.take.accepted.saturating_add(stats.branches_accepted);
                    output
                }),
            _ => self.model.transcribe_compact(samples, cancelled),
        }
        .map_err(|error| {
            if matches!(error, Error::Cancelled) {
                "Transcription cancelled"
            } else {
                "Parakeet could not transcribe this audio"
            }
        })?;
        let words = result
            .words
            .into_iter()
            .map(|word| {
                Ok(Word {
                    text: result
                        .text
                        .get(word.byte_range)
                        .ok_or("Parakeet returned invalid alignment")?
                        .to_owned(),
                    start: word.start_frame as f32 * ENCODER_FRAME_SECONDS,
                    end: word.end_frame as f32 * ENCODER_FRAME_SECONDS,
                })
            })
            .collect::<Result<_, &str>>()?;
        Ok(Output {
            text: result.text,
            words,
        })
    }
}

pub(in crate::parakeet::onnx) fn build_model(
    directory: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<OwnModel, String> {
    let failure = || "Parakeet model files are missing or incomplete".to_owned();
    let cancellation = || "Transcription cancelled".to_owned();
    Model::require_cpu().map_err(|_| "Parakeet requires AVX2 and FMA".to_owned())?;
    if cancelled() {
        return Err(cancellation());
    }
    let expected = manifest();
    if !download::is_downloaded(directory, expected.revision, expected.files)
        || !std::fs::symlink_metadata(directory).is_ok_and(|info| info.is_dir())
        || !std::fs::symlink_metadata(directory.join(BUNDLE.name)).is_ok_and(|info| info.is_file())
    {
        return Err(failure());
    }
    let file = File::open(directory.join(BUNDLE.name)).map_err(|_| failure())?;
    if !file
        .metadata()
        .is_ok_and(|info| info.is_file() && info.len() == BUNDLE.size)
    {
        return Err(failure());
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(BUNDLE.size as usize + 1)
        .map_err(|_| failure())?;
    let mut file = file.take(BUNDLE.size + 1);
    let mut page = vec![0; 1024 * 1024];
    loop {
        if cancelled() {
            return Err(cancellation());
        }
        let count = file.read(&mut page).map_err(|_| failure())?;
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&page[..count]);
    }
    Model::load_compact_w7_cancelable(&bytes, CompactW7Options::default(), cancelled)
        .map(|model| OwnModel {
            model,
            vocabularies: BiasCache::default(),
            bias: None,
            take: BiasReport::default(),
        })
        .map_err(|error| {
            if error == Error::Cancelled {
                cancellation()
            } else {
                failure()
            }
        })
}

pub(crate) fn report(outcome: Outcome, rtf: f64, placement: Placement, bias: BiasReport) {
    let code = match outcome {
        Outcome::UnsupportedCpu => "fallback_unsupported_cpu",
        Outcome::UnverifiedPackage => "fallback_unverified_package",
        Outcome::UnverifiedComparator => "fallback_unverified_ort",
        Outcome::LoadFailed => "fallback_load_failed",
        Outcome::InferenceFailed => "inference_failed",
        Outcome::Cancelled => "cancelled",
        Outcome::Ok => "ok",
    };
    log::info!(
        "engine=own_v3 outcome={code} rtf={rtf:.6} pinned={} workers={} bias_words={} bias_dropped={} bias_started={} bias_accepted={}",
        placement.pinned,
        placement.workers,
        bias.words,
        bias.dropped,
        bias.started,
        bias.accepted
    );
}

const _: () = assert!(MAX_BIAS_WORDS <= rust_speech_cpu::MAX_VOCABULARY_WORDS);

const _: () = assert!(BUNDLE.size == rust_speech_cpu::COMPACT_W7_BYTES as u64);

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires the verified 683 MB compact model in a CI-local folder"]
    fn own_v3_cold_rss() {
        use sysinfo::{get_current_pid, ProcessesToUpdate, System};

        fn rss() -> u64 {
            let pid = get_current_pid().expect("test process ID");
            let mut sys = System::new();
            sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
            sys.process(pid).expect("test process").memory()
        }

        let directory = std::env::var_os("VT_OWN_V3_MODEL_DIRECTORY").expect("compact test folder");
        let before = rss();
        let model = super::build_model(std::path::Path::new(&directory), &|| false)
            .map_err(|_| "verified compact test load failed")
            .unwrap();
        let after = rss();
        let placement = model.placement();
        let receipt =
            std::env::var_os("VT_OWN_V3_RSS_JSON").expect("compact RSS receipt destination");
        std::fs::write(
            receipt,
            serde_json::json!({
                "baseline_rss_bytes": before,
                "ready_rss_bytes": after,
                "workers": placement.workers,
                "pinned": placement.pinned,
            })
            .to_string(),
        )
        .expect("compact RSS receipt write failed");
        assert!(after > before);
    }

    #[test]
    #[ignore = "requires the verified app-local ONNX Runtime DLL staged by native CI"]
    fn own_v3_golden_tokens_vs_ort_fixture() {
        use ort::{session::Session, value::Tensor};
        use rust_speech_cpu::test_fixtures::decode_step_logits;

        crate::parakeet::onnx::runtime::initialize().expect("verified ORT test dependency");
        let rows = [
            [6.0, 3.0, -2.0, -4.0],
            [-1.0, 5.0, 5.0, 2.0],
            [-4.0, 0.0, 2.0, 9.0],
            [-2.0, 0.0, 4.0, 1.0],
        ];
        let mut ort = Session::builder()
            .unwrap()
            .with_intra_threads(1)
            .unwrap()
            .commit_from_memory(include_bytes!("fixtures/tdt-argmax.onnx"))
            .unwrap();
        let logits = Tensor::from_array(([4, 4], rows.concat())).unwrap();
        let result = ort.run(ort::inputs![logits]).unwrap();
        let (_, ort_tokens) = result["tokens"].try_extract_tensor::<i64>().unwrap();

        let duration = [-1.0, 4.0, -2.0, -3.0, -4.0];
        let steps = decode_step_logits(rows.map(|row| (row.to_vec(), duration))).unwrap();
        let ours: Vec<_> = steps.iter().map(|step| i64::from(step.token)).collect();
        assert_eq!(ort_tokens, [0, 1, 3, 2]);
        assert_eq!(ours, ort_tokens);
        assert_eq!(
            steps.iter().map(|step| step.frame).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        assert_eq!(
            steps
                .iter()
                .map(|step| step.token_margin.to_bits())
                .collect::<Vec<_>>(),
            [3.0_f32, 0.0, 7.0, 3.0].map(f32::to_bits)
        );
    }
}
