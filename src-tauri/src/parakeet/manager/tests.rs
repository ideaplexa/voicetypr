#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use super::{
    cohere_installed_size_for_install, cohere_pin_install, cohere_update_size,
    fluid_audio_model_dir, model_files_complete, CoherePinInstall,
};
use super::{ParakeetManager, PreloadOutcome};
use crate::parakeet::models::AVAILABLE_MODELS;
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use std::fs;
#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
use tempfile::TempDir;

/// A stand-in sidecar diarization: runs until its cancel flag is set,
/// then stops, as the sidecar does by stopping its process.
async fn sidecar_until_cancelled(
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<super::ParakeetResponse, super::ParakeetError> {
    while !cancel.load(std::sync::atomic::Ordering::Relaxed) {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Err(super::diarization_cancelled())
}

fn test_engine() -> &'static crate::transcription::engine_priority::EnginePriority {
    Box::leak(Box::new(
        crate::transcription::engine_priority::EnginePriority::new(),
    ))
}

fn engine_is_free(engine: &crate::transcription::engine_priority::EnginePriority) -> bool {
    use futures_util::FutureExt;
    engine
        .acquire(
            crate::transcription::engine_priority::EngineUse::Dictation,
            || true,
        )
        .now_or_never()
        .flatten()
        .is_some()
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_running_diarization_stops_it_promptly_and_frees_the_engine() {
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = cancel.clone();
    let engine = test_engine();

    let diarize = super::diarize_in_turn(
        engine,
        move || flag.load(std::sync::atomic::Ordering::Relaxed),
        || sidecar_until_cancelled(cancel.clone()),
    );
    tokio::pin!(diarize);
    assert!(futures_util::poll!(&mut diarize).is_pending());
    assert!(!engine_is_free(engine));
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), diarize)
        .await
        .expect("the running diarization did not stop on cancel");

    assert!(result.is_err());
    assert!(engine_is_free(engine));
}

#[tokio::test(start_paused = true)]
async fn a_diarization_waiting_for_the_engine_stops_waiting_on_cancel() {
    let engine = test_engine();
    let dictation = engine
        .acquire(
            crate::transcription::engine_priority::EngineUse::Dictation,
            || false,
        )
        .await
        .unwrap();
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ran = std::sync::atomic::AtomicBool::new(false);

    let diarize = super::diarize_in_turn(
        engine,
        || cancel.load(std::sync::atomic::Ordering::Relaxed),
        || async {
            ran.store(true, std::sync::atomic::Ordering::SeqCst);
            Err(super::diarization_cancelled())
        },
    );
    tokio::pin!(diarize);
    assert!(futures_util::poll!(&mut diarize).is_pending());
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let result = tokio::time::timeout(std::time::Duration::from_secs(1), diarize)
        .await
        .expect("the wait for the engine did not stop on cancel");

    assert!(result.is_err());
    assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
    drop(dictation);
}

#[test]
fn switched_selection_skips_preload_without_a_failure() {
    let model = "parakeet-tdt-0.6b-v3";
    assert_eq!(
        PreloadOutcome::for_selection(Some("parakeet"), Some(model), model),
        PreloadOutcome::Loaded
    );
    assert_eq!(
        PreloadOutcome::for_selection(Some("whisper"), Some("base"), model),
        PreloadOutcome::Superseded
    );
    assert_eq!(
        PreloadOutcome::for_selection(Some("parakeet"), Some("other"), model),
        PreloadOutcome::Superseded
    );
}

#[tokio::test(start_paused = true)]
async fn cancelled_wait_for_local_model_gate_returns_promptly() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    let gate = tokio::sync::Mutex::new(());
    let held = gate.lock().await;
    let cancel = AtomicBool::new(false);
    let waiter = ParakeetManager::lock_local_model_gate_with_cancel(&gate, &cancel);
    tokio::pin!(waiter);

    assert!(futures_util::poll!(&mut waiter).is_pending());
    cancel.store(true, Ordering::SeqCst);
    let result = tokio::time::timeout(Duration::from_millis(250), waiter)
        .await
        .expect("cancelled waiter must not wait for the held gate");
    assert_eq!(result.unwrap_err().to_string(), "Transcription cancelled");
    drop(held);
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn fluid_audio_model_dir_matches_fluidaudio_cache_shape() {
    let temp = TempDir::new().expect("temp dir");

    for definition in AVAILABLE_MODELS.iter() {
        assert_eq!(
            fluid_audio_model_dir(temp.path(), definition),
            temp.path()
                .join("Library/Application Support/FluidAudio/Models")
                .join(definition.cache_subdir)
        );
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn model_files_complete_rejects_partial_cache() {
    let temp = TempDir::new().expect("temp dir");
    let definition = &AVAILABLE_MODELS[0];
    let model_dir = temp.path().join(definition.id);
    fs::create_dir_all(&model_dir).expect("model dir");
    fs::create_dir_all(model_dir.join(definition.files[0].filename)).expect("one model file");

    assert!(!model_files_complete(&model_dir, definition));
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn model_files_complete_accepts_required_files() {
    let temp = TempDir::new().expect("temp dir");
    let definition = &AVAILABLE_MODELS[0];
    let model_dir = temp.path().join(definition.id);
    fs::create_dir_all(&model_dir).expect("model dir");

    for file in definition.files {
        let path = model_dir.join(file.filename);
        if file.filename.ends_with(".mlmodelc") {
            fs::create_dir_all(path).expect("model package");
        } else {
            fs::write(path, b"{}").expect("model asset");
        }
    }

    assert!(model_files_complete(&model_dir, definition));
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn pinned_coreml_cache_waits_for_the_last_bundle_file() {
    for (id, encoder) in [("parakeet-ultra", "Encoder.mlmodelc")] {
        let definition = AVAILABLE_MODELS.iter().find(|m| m.id == id).unwrap();
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        for file in definition.files {
            let path = root.join(file.filename);
            if file.filename.ends_with(".mlmodelc") {
                fs::create_dir_all(path.join("analytics")).unwrap();
                fs::create_dir_all(path.join("weights")).unwrap();
                for asset in [
                    "analytics/coremldata.bin",
                    "coremldata.bin",
                    "model.mil",
                    "weights/weight.bin",
                ] {
                    fs::write(path.join(asset), b"data").unwrap();
                }
                if file.filename.starts_with("cohere_") || file.filename == "Preprocessor.mlmodelc"
                {
                    fs::write(path.join("metadata.json"), b"{}").unwrap();
                }
            } else {
                fs::write(path, b"{}").unwrap();
            }
        }
        let weights = root.join(encoder).join("weights/weight.bin");
        let partial = weights.with_extension("bin.partial");
        fs::rename(&weights, &partial).unwrap();
        assert!(!model_files_complete(root, definition), "{id} interrupted");
        fs::rename(&partial, &weights).unwrap();
        assert!(model_files_complete(root, definition), "{id} complete");
        fs::write(&weights, []).unwrap();
        assert!(!model_files_complete(root, definition), "{id} empty");
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn nemotron_is_complete_with_either_encoder() {
    let definition = AVAILABLE_MODELS
        .iter()
        .find(|model| {
            model.kind == crate::parakeet::models::ParakeetModelKind::NemotronMultilingual1120
        })
        .expect("Nemotron model");

    for encoder in ["encoder.mlmodelc", "encoder_v2.mlmodelc"] {
        let temp = TempDir::new().expect("temp dir");
        let model_dir = temp.path().join(definition.id);
        fs::create_dir_all(&model_dir).expect("model dir");
        for file in definition.files {
            let name = if file.filename == "encoder.mlmodelc" {
                encoder
            } else {
                file.filename
            };
            let path = model_dir.join(name);
            if name.ends_with(".mlmodelc") {
                fs::create_dir_all(path).expect("model package");
            } else {
                fs::write(path, b"{}").expect("model asset");
            }
        }
        assert!(model_files_complete(&model_dir, definition), "{encoder}");
    }

    let temp = TempDir::new().expect("temp dir");
    let model_dir = temp.path().join(definition.id);
    fs::create_dir_all(&model_dir).expect("model dir");
    for file in definition.files {
        if file.filename != "encoder.mlmodelc" {
            fs::create_dir_all(model_dir.join(file.filename)).expect("model file");
        }
    }
    assert!(!model_files_complete(&model_dir, definition));
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
const TEST_CURRENT_COHERE_PIN: crate::parakeet::pins::ParakeetModelPin =
    crate::parakeet::pins::ParakeetModelPin {
        revision: "test-current-revision",
        files: &[
            crate::parakeet::pins::ParakeetPinnedFile {
                filename: "encoder.bin",
                size: 7,
                sha256: "97b0560280ed60a5a1eaa1bc45492543c8a986ad5a25b468c427eb83c3e88191",
            },
            crate::parakeet::pins::ParakeetPinnedFile {
                filename: "vocab.json",
                size: 13,
                sha256: "825ca00d92566d9880fc9d3bf4174eaa5bc42bce604a69a757aa2b013c3e4f0e",
            },
        ],
    };

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
const TEST_LEGACY_COHERE_PIN: crate::parakeet::pins::ParakeetModelPin =
    crate::parakeet::pins::ParakeetModelPin {
        revision: "test-legacy-revision",
        files: &[
            crate::parakeet::pins::ParakeetPinnedFile {
                filename: "encoder.bin",
                size: 6,
                sha256: "c49fea7425fa7f8699897a97c159c6690267d9003bb78c53fafa8fc15c325d84",
            },
            crate::parakeet::pins::ParakeetPinnedFile {
                filename: "vocab.json",
                size: 12,
                sha256: "9e601841ef72d16960a4b38ca810a28d94e41f6c5f8371e4a10eab87c985b3a5",
            },
        ],
    };

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn dual_manifest_definition() -> crate::parakeet::models::ParakeetModelDefinition {
    let mut definition = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "cohere-transcribe-2-nano-8bit")
        .expect("Cohere Nano definition")
        .clone();
    definition.pin = Some(TEST_CURRENT_COHERE_PIN);
    definition.legacy_pin = Some(TEST_LEGACY_COHERE_PIN);
    definition.estimated_size = 123_456;
    definition
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
fn write_test_generation(model_dir: &std::path::Path, generation: &str) {
    fs::create_dir_all(model_dir).expect("model dir");
    match generation {
        "current" => {
            fs::write(model_dir.join("encoder.bin"), b"current").expect("encoder");
            fs::write(model_dir.join("vocab.json"), b"current-vocab").expect("vocab");
        }
        "legacy" => {
            fs::write(model_dir.join("encoder.bin"), b"legacy").expect("encoder");
            fs::write(model_dir.join("vocab.json"), b"legacy-vocab").expect("vocab");
        }
        _ => panic!("unknown test generation"),
    }
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn cohere_current_and_legacy_manifests_both_count_as_complete() {
    let definition = dual_manifest_definition();
    let temp = TempDir::new().expect("temp dir");
    let model_dir = temp.path().join("model");

    write_test_generation(&model_dir, "legacy");
    assert_eq!(
        cohere_pin_install(&model_dir, &definition),
        CoherePinInstall::Earlier
    );
    assert!(model_files_complete(&model_dir, &definition));

    write_test_generation(&model_dir, "current");
    assert_eq!(
        cohere_pin_install(&model_dir, &definition),
        CoherePinInstall::Current
    );
    assert!(model_files_complete(&model_dir, &definition));
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn cohere_installed_size_reports_the_generation_on_disk() {
    let definition = dual_manifest_definition();
    assert_eq!(
        cohere_installed_size_for_install(CoherePinInstall::Current, &definition),
        20
    );
    assert_eq!(
        cohere_installed_size_for_install(CoherePinInstall::Earlier, &definition),
        18
    );
    assert_eq!(
        cohere_installed_size_for_install(CoherePinInstall::Missing, &definition),
        123_456
    );

    let nano = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "cohere-transcribe-2-nano-8bit")
        .expect("Cohere Nano definition");
    assert_eq!(
        cohere_installed_size_for_install(CoherePinInstall::Earlier, nano),
        529_794_507
    );
    assert_eq!(
        cohere_installed_size_for_install(CoherePinInstall::Current, nano),
        509_944_000
    );
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn cohere_update_size_is_reported_only_for_an_earlier_generation() {
    let definition = dual_manifest_definition();
    let temp = TempDir::new().expect("temp dir");
    let model_dir = temp.path().join("model");

    write_test_generation(&model_dir, "legacy");
    assert_eq!(cohere_update_size(&model_dir, &definition), Some(20));

    write_test_generation(&model_dir, "current");
    assert_eq!(cohere_update_size(&model_dir, &definition), None);

    fs::write(model_dir.join("encoder.bin"), b"corrupt").expect("corrupt encoder");
    assert_eq!(
        cohere_pin_install(&model_dir, &definition),
        CoherePinInstall::Missing
    );
    assert_eq!(cohere_update_size(&model_dir, &definition), None);
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn stale_cohere_revision_marker_does_not_hide_a_valid_install() {
    let definition = dual_manifest_definition();
    let temp = TempDir::new().expect("temp dir");
    let model_dir = temp.path().join("model");
    write_test_generation(&model_dir, "current");

    fs::write(
        model_dir.join(".voicetypr-revision"),
        TEST_LEGACY_COHERE_PIN.revision,
    )
    .expect("stale marker");
    assert_eq!(
        cohere_pin_install(&model_dir, &definition),
        CoherePinInstall::Current
    );

    fs::write(model_dir.join(".voicetypr-revision"), b"not-a-revision").expect("corrupt marker");
    assert_eq!(
        cohere_pin_install(&model_dir, &definition),
        CoherePinInstall::Current
    );

    write_test_generation(&model_dir, "legacy");
    fs::write(
        model_dir.join(".voicetypr-revision"),
        TEST_CURRENT_COHERE_PIN.revision,
    )
    .expect("wrong-generation marker");
    assert_eq!(
        cohere_pin_install(&model_dir, &definition),
        CoherePinInstall::Earlier
    );
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn same_shape_generations_are_resolved_by_large_file_hashes() {
    use sha2::{Digest, Sha256};

    fn digest(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn pin(
        revision: &'static str,
        small_sha256: String,
        large_sha256: String,
        large_size: u64,
    ) -> crate::parakeet::pins::ParakeetModelPin {
        let files = Box::leak(Box::new([
            crate::parakeet::pins::ParakeetPinnedFile {
                filename: "weights.bin",
                size: large_size,
                sha256: Box::leak(large_sha256.into_boxed_str()),
            },
            crate::parakeet::pins::ParakeetPinnedFile {
                filename: "vocab.json",
                size: 6,
                sha256: Box::leak(small_sha256.into_boxed_str()),
            },
        ]));
        crate::parakeet::pins::ParakeetModelPin { revision, files }
    }

    let large_size = 4 * 1024 * 1024 + 1;
    let current_weights = vec![0u8; large_size as usize];
    let mut legacy_weights = current_weights.clone();
    *legacy_weights.last_mut().expect("last byte") = 1;
    let vocab = b"shared";
    let vocab_sha256 = digest(vocab);
    let mut definition = dual_manifest_definition();
    definition.pin = Some(pin(
        "same-shape-current",
        vocab_sha256.clone(),
        digest(&current_weights),
        large_size,
    ));
    definition.legacy_pin = Some(pin(
        "same-shape-legacy",
        vocab_sha256,
        digest(&legacy_weights),
        large_size,
    ));

    let temp = TempDir::new().expect("temp dir");
    let model_dir = temp.path().join("model");
    fs::create_dir_all(&model_dir).expect("model dir");
    fs::write(model_dir.join("vocab.json"), vocab).expect("vocab");
    // A wrong marker must not short-circuit generation resolution; with no
    // small-file difference, only the large weight digest can resolve it.
    fs::write(model_dir.join(".voicetypr-revision"), b"not-a-revision").expect("marker");

    fs::write(model_dir.join("weights.bin"), &current_weights).expect("current weights");
    assert_eq!(
        cohere_pin_install(&model_dir, &definition),
        CoherePinInstall::Current
    );

    fs::write(model_dir.join("weights.bin"), &legacy_weights).expect("legacy weights");
    assert_eq!(
        cohere_pin_install(&model_dir, &definition),
        CoherePinInstall::Earlier
    );
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn same_size_corrupt_cross_kv_weight_is_rejected_with_and_without_revision_marker() {
    use sha2::{Digest, Sha256};

    fn digest(bytes: &[u8]) -> &'static str {
        Box::leak(format!("{:x}", Sha256::digest(bytes)).into_boxed_str())
    }

    // Exceeds CATALOG_HASH_MAX_BYTES (4 MiB) to exercise the large-file path.
    let cross_kv_size = 4 * 1024 * 1024 + 64;
    let valid_cross_kv = vec![0x42u8; cross_kv_size as usize];
    let mut corrupt_cross_kv = valid_cross_kv.clone();
    *corrupt_cross_kv.last_mut().expect("last byte") ^= 0xFF;
    let vocab = b"vocab";

    let files = Box::leak(Box::new([
        crate::parakeet::pins::ParakeetPinnedFile {
            filename: "cohere_cross_kv.mlmodelc/weights/weight.bin",
            size: cross_kv_size,
            sha256: digest(&valid_cross_kv),
        },
        crate::parakeet::pins::ParakeetPinnedFile {
            filename: "vocab.json",
            size: vocab.len() as u64,
            sha256: digest(vocab),
        },
    ]));
    let mut definition = dual_manifest_definition();
    definition.pin = Some(crate::parakeet::pins::ParakeetModelPin {
        revision: "v5-cross-kv-rev",
        files,
    });
    definition.legacy_pin = None;

    let temp = TempDir::new().expect("temp dir");
    let model_dir = temp.path().join("model");
    let cross_kv_path = model_dir.join("cohere_cross_kv.mlmodelc/weights/weight.bin");
    fs::create_dir_all(cross_kv_path.parent().expect("parent")).expect("dirs");
    fs::write(model_dir.join("vocab.json"), vocab).expect("vocab");
    fs::write(&cross_kv_path, &valid_cross_kv).expect("valid cross kv");

    // Valid install passes both without and with a matching revision marker.
    assert_eq!(
        cohere_pin_install(&model_dir, &definition),
        CoherePinInstall::Current
    );
    fs::write(model_dir.join(".voicetypr-revision"), b"v5-cross-kv-rev").expect("marker");
    assert_eq!(
        cohere_pin_install(&model_dir, &definition),
        CoherePinInstall::Current
    );

    // Same-size corruption of cross_kv fails WITH a matching revision marker...
    fs::write(&cross_kv_path, &corrupt_cross_kv).expect("corrupt cross kv");
    assert_eq!(
        cohere_pin_install(&model_dir, &definition),
        CoherePinInstall::Missing
    );

    // ...and also fails WITHOUT any revision marker.
    fs::remove_file(model_dir.join(".voicetypr-revision")).expect("remove marker");
    assert_eq!(
        cohere_pin_install(&model_dir, &definition),
        CoherePinInstall::Missing
    );
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn settled_file_hash_cache_reuses_digest_and_invalidates_on_change() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, SystemTime};

    let temp = TempDir::new().expect("temp dir");
    let path = temp.path().join("weight.bin");
    fs::write(&path, b"original-bytes").expect("write original");

    let calls = AtomicUsize::new(0);
    let compute = |p: &std::path::Path| {
        calls.fetch_add(1, Ordering::SeqCst);
        String::from_utf8(fs::read(p).ok()?).ok()
    };

    // Freshly written files bypass the cache so rapid writes cannot collide on
    // filesystem timestamp granularity.
    let immediate = SystemTime::now();
    assert_eq!(
        super::cache::hash_file_cached_for_test(&path, immediate, compute).as_deref(),
        Some("original-bytes")
    );
    assert_eq!(
        super::cache::hash_file_cached_for_test(&path, immediate, compute).as_deref(),
        Some("original-bytes")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Once settled (>2s older than `now`), the first read populates the cache
    // and subsequent reads reuse it without rehashing.
    let settled = SystemTime::now() + Duration::from_secs(10);
    assert_eq!(
        super::cache::hash_file_cached_for_test(&path, settled, compute).as_deref(),
        Some("original-bytes")
    );
    assert_eq!(
        super::cache::hash_file_cached_for_test(&path, settled, compute).as_deref(),
        Some("original-bytes")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // Mutating the file changes its metadata stamp and immediately invalidates
    // the cached digest.
    fs::write(&path, b"mutated-bytes!").expect("write mutated");
    let later = SystemTime::now() + Duration::from_secs(20);
    assert_eq!(
        super::cache::hash_file_cached_for_test(&path, later, compute).as_deref(),
        Some("mutated-bytes!")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 4);
}

#[cfg(not(all(target_os = "windows", target_arch = "x86_64")))]
#[test]
fn shipped_cohere_pins_cover_the_exact_catalog_size_and_nano_legacy_generation() {
    for definition in AVAILABLE_MODELS
        .iter()
        .filter(|model| model.kind.is_cohere())
    {
        let pin = definition.pin.expect("active Cohere pin");
        assert_eq!(
            pin.files.iter().map(|file| file.size).sum::<u64>(),
            definition.estimated_size,
            "{} size",
            definition.id
        );

        match definition.id {
            "cohere-transcribe-2-nano-8bit" => {
                assert_eq!(pin.revision, "e7abe35295a4d6e7cea3d8c81655f7223f10b31f");
                assert_eq!(pin.files.len(), 22);
                assert_eq!(definition.estimated_size, 509_944_000);
                let legacy = definition.legacy_pin.expect("Nano Q8 legacy pin");
                assert_eq!(legacy.revision, "e662d2c9cf781c4a6303f023d99999e8acfcbe87");
                assert_eq!(legacy.files.len(), 11);
                assert_eq!(
                    legacy.files.iter().map(|file| file.size).sum::<u64>(),
                    529_794_507
                );
            }
            "cohere-transcribe-2-nano-full" => {
                assert_eq!(pin.revision, "e7abe35295a4d6e7cea3d8c81655f7223f10b31f");
                assert_eq!(pin.files.len(), 22);
                assert_eq!(definition.estimated_size, 942_521_796);
                let legacy = definition.legacy_pin.expect("Nano F16 legacy pin");
                assert_eq!(legacy.revision, "e662d2c9cf781c4a6303f023d99999e8acfcbe87");
                assert_eq!(legacy.files.len(), 11);
                assert_eq!(
                    legacy.files.iter().map(|file| file.size).sum::<u64>(),
                    887_044_372
                );
            }
            "cohere-transcribe-2-8bit" => {
                assert_eq!(pin.revision, "7e55105d7e9c73699685a53df293f0227340a111");
                assert_eq!(pin.files.len(), 22);
                assert_eq!(definition.estimated_size, 2_262_420_058);
                assert!(definition.legacy_pin.is_none(), "Full 2.0 8-bit legacy pin");
            }
            "cohere-transcribe-2-full" => {
                assert_eq!(pin.revision, "3f6bb6d6f043ce1b3f642a1e879f3aea01ece01c");
                assert_eq!(pin.files.len(), 11);
                assert!(definition.legacy_pin.is_none(), "Full 2.0 legacy pin");
            }
            id => panic!("unexpected Cohere model: {id}"),
        }
    }
}

#[test]
fn native_models_use_distinct_sidecar_versions() {
    let unified = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "parakeet-unified-640ms")
        .expect("Unified model");
    assert_eq!(ParakeetManager::model_version_for(unified), "unified_640");

    let multilingual = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "nemotron-multilingual-1120ms")
        .expect("Nemotron model");
    assert_eq!(
        ParakeetManager::model_version_for(multilingual),
        "nemotron_multilingual_1120"
    );

    let cohere_8bit = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "cohere-transcribe-2-8bit")
        .expect("Cohere 8-bit full model");
    assert_eq!(
        ParakeetManager::model_version_for(cohere_8bit),
        "cohere_2_8bit"
    );

    let cohere = AVAILABLE_MODELS
        .iter()
        .find(|model| model.id == "cohere-transcribe-2-full")
        .expect("Cohere full model");
    assert_eq!(ParakeetManager::model_version_for(cohere), "cohere_2_full");
}
