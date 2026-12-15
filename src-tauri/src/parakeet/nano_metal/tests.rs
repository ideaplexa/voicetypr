//! Pilot routing, admission and worker lifecycle, driven against a scripted
//! stand-in for `cohere-worker` that speaks the same protocol.

use super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

const NANO: &str = "cohere-transcribe-2-nano-8bit";

fn pin(name: &'static str, bytes: &[u8]) -> Pinned {
    Pinned {
        name,
        size: bytes.len() as u64,
        sha256: Box::leak(format!("{:x}", Sha256::digest(bytes)).into_boxed_str()),
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    pins: Pins,
}

const MODEL_BYTES: &[u8] = b"model fixture";
const WEIGHT_BYTES: &[u8] = b"weights";
const BIAS_BYTES: &[u8] = b"bias";

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let pins = Pins {
        model: pin(MODEL.name, MODEL_BYTES),
        weights: pin(HEAD_WEIGHTS.name, WEIGHT_BYTES),
        bias: pin(HEAD_BIAS.name, BIAS_BYTES),
    };
    let models = dir.path().join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join(MODEL.name), MODEL_BYTES).unwrap();
    std::fs::write(models.join(HEAD_WEIGHTS.name), WEIGHT_BYTES).unwrap();
    std::fs::write(models.join(HEAD_BIAS.name), BIAS_BYTES).unwrap();
    Fixture { dir, pins }
}

const LOADED: &str =
    r#"echo "{\"v\":1,\"id\":\"$id\",\"type\":\"loaded\",\"spec\":true,\"load_us\":1}""#;
const LOAD_FAILS: &str = r#"echo "{\"v\":1,\"id\":\"$id\",\"type\":\"error\",\"code\":\"load_failed\",\"first_token\":false}""#;
const OK: &str = r#"echo "{\"v\":1,\"id\":\"$id\",\"type\":\"first_token\"}"; echo "{\"v\":1,\"id\":\"$id\",\"type\":\"result\",\"text\":\"own words\",\"stats\":{\"frames\":51,\"tokens\":3,\"passes\":2,\"accepted\":2,\"spec\":true,\"encode_us\":1000,\"decode_us\":2000}}""#;
const FIRST_THEN_HANG: &str =
    r#"echo "{\"v\":1,\"id\":\"$id\",\"type\":\"first_token\"}"; exec sleep 30"#;

impl Fixture {
    fn models(&self) -> PathBuf {
        self.dir.path().join("models")
    }

    /// A take of `seconds` of quiet 16 kHz mono PCM16, as the recorder writes.
    fn wav(&self, seconds: f32) -> PathBuf {
        let path = self.dir.path().join(format!("take-{seconds}.wav"));
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for i in 0..(seconds * 16_000.0) as usize {
            writer.write_sample(((i % 64) as i16 - 32) * 8).unwrap();
        }
        writer.finalize().unwrap();
        path
    }

    /// Writes the stand-in worker. `on_transcribe` runs after the PCM frame
    /// has been read, with the take's id in `$id`. Each spawn appends its pid
    /// to `pids`.
    fn script(&self, on_load: &str, on_transcribe: &str, after_eof: &str) -> NanoMetal {
        let script = self.dir.path().join("cohere-worker");
        let pids = self.dir.path().join("pids");
        let body = format!(
            r#"#!/bin/sh
echo $$ >> '{pids}'
echo '{{"v":1,"type":"ready","protocol":1,"worker_id":"f","backend":"metal"}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([0-9]*\)".*/\1/p')
  case "$line" in
    *'"type":"load"'*) {on_load} ;;
    *'"type":"transcribe"'*)
      n=$(printf '%s' "$line" | sed -n 's/.*"samples":\([0-9]*\).*/\1/p')
      dd bs=1 count=$((n * 4)) of=/dev/null 2>/dev/null
      {on_transcribe} ;;
    *'"type":"shutdown"'*) echo "{{\"v\":1,\"id\":\"$id\",\"type\":\"bye\"}}"; exit 0 ;;
  esac
done
{after_eof}
"#,
            pids = pids.display(),
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        NanoMetal::with(self.models(), Some(script), self.pins)
    }

    fn worker(&self, on_transcribe: &str) -> NanoMetal {
        self.script(LOADED, on_transcribe, "")
    }

    fn pids(&self) -> Vec<i32> {
        std::fs::read_to_string(self.dir.path().join("pids"))
            .map(|s| s.lines().map(|l| l.parse().unwrap()).collect())
            .unwrap_or_default()
    }

    fn last_pid(&self) -> i32 {
        *self.pids().last().expect("a worker was spawned")
    }
}

fn running(pid: i32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

async fn take(pilot: &NanoMetal, wav: &Path) -> Attempt {
    pilot.take(true, NANO, wav, Some("en"), None).await
}

fn text(attempt: Attempt) -> String {
    match attempt {
        Attempt::Done(Ok(ParakeetResponse::Transcription { text, .. })) => text,
        other => panic!("expected an own take, got {other:?}"),
    }
}

#[test]
fn flag_off_and_other_models_keep_core_ml_untouched() {
    assert_eq!(route(false, NANO, Some("en")), Route::Off);
    assert_eq!(route(true, "parakeet-tdt-0.6b-v3", Some("en")), Route::Off);
    assert_eq!(
        route(true, "cohere-transcribe-2-nano-full", Some("en-US")),
        Route::Own("en".into())
    );
    assert_eq!(route(true, NANO, None), Route::CoreMl(Fallback::Language));
    assert_eq!(
        route(true, NANO, Some("auto")),
        Route::CoreMl(Fallback::Language)
    );
    assert_eq!(
        route(true, NANO, Some("ru")),
        Route::CoreMl(Fallback::Language)
    );
}

#[tokio::test]
async fn flag_off_reads_no_files_and_starts_no_worker() {
    let f = fixture();
    let pilot = f.worker("exit 9");
    let missing = f.dir.path().join("no-such.wav");
    for (enabled, model) in [(false, NANO), (true, "parakeet-tdt-0.6b-v3")] {
        assert!(matches!(
            pilot.take(enabled, model, &missing, Some("en"), None).await,
            Attempt::Off
        ));
    }
    assert!(f.pids().is_empty());
    assert!(pilot.session.lock().await.package.is_none());
}

#[tokio::test]
async fn admitted_take_runs_on_the_worker_and_stays_warm() {
    let f = fixture();
    let pilot = f.worker(OK);
    let wav = f.wav(1.0);
    for _ in 0..3 {
        assert_eq!(text(take(&pilot, &wav).await), "own words");
    }
    assert_eq!(f.pids().len(), 1, "the worker stays warm between takes");
}

#[tokio::test]
async fn take_longer_than_encoder_cap_uses_coreml() {
    let f = fixture();
    let pilot = f.worker(OK);
    assert!(matches!(
        take(&pilot, &f.wav(35.5)).await,
        Attempt::Fallback(Fallback::TooLong)
    ));
    assert!(f.pids().is_empty(), "no worker for a take over the cap");
    assert!(matches!(take(&pilot, &f.wav(34.9)).await, Attempt::Off));
    let f = fixture();
    let pilot = f.worker(OK);
    assert_eq!(text(take(&pilot, &f.wav(34.9)).await), "own words");
}

#[tokio::test]
async fn admission_rejects_wrong_size_or_hash_and_stays_on_coreml_without_rehashing() {
    for corrupt in [&b"model fixture!"[..], &b"model fixturE"[..]] {
        let f = fixture();
        std::fs::write(f.models().join(MODEL.name), corrupt).unwrap();
        let pilot = f.worker(OK);
        let wav = f.wav(1.0);
        assert!(matches!(
            take(&pilot, &wav).await,
            Attempt::Fallback(Fallback::Package)
        ));
        // Repairing the file mid-session changes nothing: the session stays
        // on Core ML and the file is not hashed again.
        std::fs::write(f.models().join(MODEL.name), MODEL_BYTES).unwrap();
        assert!(matches!(take(&pilot, &wav).await, Attempt::Off));
        assert!(f.pids().is_empty());
    }
}

#[tokio::test]
async fn an_admitted_package_is_not_hashed_again() {
    let f = fixture();
    let pilot = f.worker(OK);
    let wav = f.wav(1.0);
    assert_eq!(text(take(&pilot, &wav).await), "own words");
    std::fs::write(f.models().join(MODEL.name), b"model fixturE").unwrap();
    assert_eq!(text(take(&pilot, &wav).await), "own words");
}

/// A missing or rejected draft head still runs the take on our runtime, as
/// plain greedy N8: the load names no head and nothing falls back.
#[tokio::test]
async fn a_missing_or_wrong_head_decodes_plain_without_fallback() {
    type Damage = fn(&Path);
    let damage: [(&str, Damage); 4] = [
        ("intact", |_| {}),
        ("corrupt bias", |m| {
            std::fs::write(m.join(HEAD_BIAS.name), b"bias!").unwrap()
        }),
        ("corrupt weights", |m| {
            std::fs::write(m.join(HEAD_WEIGHTS.name), b"weightz").unwrap()
        }),
        ("missing weights", |m| {
            std::fs::remove_file(m.join(HEAD_WEIGHTS.name)).unwrap()
        }),
    ];
    for (name, damage) in damage {
        let f = fixture();
        damage(&f.models());
        let loads = f.dir.path().join("loads");
        let on_load = format!(
            r#"printf '%s\n' "$line" >> '{}'; case "$line" in *head_weights*) s=true ;; *) s=false ;; esac; echo "{{\"v\":1,\"id\":\"$id\",\"type\":\"loaded\",\"spec\":$s,\"load_us\":1}}""#,
            loads.display()
        );
        let pilot = f.script(&on_load, OK, "");
        assert_eq!(text(take(&pilot, &f.wav(1.0)).await), "own words", "{name}");
        let load = std::fs::read_to_string(&loads).unwrap();
        let intact = name == "intact";
        assert_eq!(load.contains("head_weights"), intact, "{name}");
        assert_eq!(load.contains("head_bias"), intact, "{name}");
        assert_eq!(pilot.session.lock().await.spec, intact, "{name}");
    }
    let f = fixture();
    std::fs::remove_file(f.models().join(MODEL.name)).unwrap();
    assert_eq!(admit(&f.models(), f.pins), None);
}

/// Every failure before the first token sends the same take to Core ML; after
/// the first token it is a typed error and no second engine runs.
#[tokio::test]
async fn fallback_matrix() {
    let error_before = r#"echo "{\"v\":1,\"id\":\"$id\",\"type\":\"error\",\"code\":\"decode_failed\",\"first_token\":false}""#;
    let error_after = r#"echo "{\"v\":1,\"id\":\"$id\",\"type\":\"first_token\"}"; echo "{\"v\":1,\"id\":\"$id\",\"type\":\"error\",\"code\":\"decode_limit\",\"first_token\":true}""#;
    let crash_after = r#"echo "{\"v\":1,\"id\":\"$id\",\"type\":\"first_token\"}"; exit 3"#;
    let cases: [(&str, &str, &str, Option<Fallback>); 7] = [
        ("load fails", LOAD_FAILS, OK, Some(Fallback::Load)),
        ("dies during load", "exit 4", OK, Some(Fallback::Load)),
        (
            "error before first token",
            LOADED,
            error_before,
            Some(Fallback::Refused),
        ),
        (
            "crash before first token",
            LOADED,
            "exit 3",
            Some(Fallback::Lost),
        ),
        (
            "garbage before first token",
            LOADED,
            "echo not-json",
            Some(Fallback::Lost),
        ),
        ("error after first token", LOADED, error_after, None),
        ("crash after first token", LOADED, crash_after, None),
    ];
    for (name, on_load, on_transcribe, expected) in cases {
        let f = fixture();
        let pilot = f.script(on_load, on_transcribe, "");
        let attempt = take(&pilot, &f.wav(1.0)).await;
        match expected {
            Some(reason) => assert!(
                matches!(attempt, Attempt::Fallback(r) if r == reason),
                "{name}: {attempt:?}"
            ),
            None => assert!(
                matches!(
                    attempt,
                    Attempt::Done(Err(ParakeetError::SidecarError { .. }))
                ),
                "{name}: {attempt:?}"
            ),
        }
    }
}

#[tokio::test]
async fn worker_crash_falls_back_to_coreml() {
    let f = fixture();
    let pilot = f.worker("exit 3");
    let wav = f.wav(1.0);
    assert!(matches!(
        take(&pilot, &wav).await,
        Attempt::Fallback(Fallback::Lost)
    ));
    assert!(!running(f.last_pid()), "the crashed worker is reaped");
    // Later takes go straight to Core ML without a respawn.
    assert!(matches!(take(&pilot, &wav).await, Attempt::Off));
    assert_eq!(f.pids().len(), 1);
}

#[tokio::test]
async fn load_failure_keeps_the_session_on_coreml() {
    let f = fixture();
    let pilot = NanoMetal::with(
        f.models(),
        Some(f.dir.path().join("missing-worker")),
        f.pins,
    );
    let wav = f.wav(1.0);
    assert!(matches!(
        take(&pilot, &wav).await,
        Attempt::Fallback(Fallback::Load)
    ));
    assert!(matches!(take(&pilot, &wav).await, Attempt::Off));
    let f = fixture();
    let pilot = f.script(LOAD_FAILS, OK, "");
    assert!(matches!(
        take(&pilot, &wav).await,
        Attempt::Fallback(Fallback::Load)
    ));
    assert!(matches!(take(&pilot, &wav).await, Attempt::Off));
    assert_eq!(f.pids().len(), 1, "a failed load is not retried");
}

#[tokio::test]
async fn worker_cancel_stops_within_100ms_or_is_killed() {
    // Acknowledges and drains: the take ends cancelled and the worker stays
    // warm. The cancel is the client's next id; no fork, so the stand-in
    // answers inside the 100 ms even on a loaded machine.
    let acks = r#"echo "{\"v\":1,\"id\":\"$id\",\"type\":\"first_token\"}"; IFS= read -r c; cid=$((id + 1)); echo "{\"v\":1,\"id\":\"$cid\",\"type\":\"cancel_ack\",\"target_id\":\"$id\",\"draining\":true}"; echo "{\"v\":1,\"id\":\"$id\",\"type\":\"cancelled\"}""#;
    for (script, killed) in [(acks, false), (FIRST_THEN_HANG, true)] {
        let f = fixture();
        let pilot = Arc::new(f.worker(script));
        // Short: the stand-in reads the frame a byte at a time, and a cancel
        // that lands mid-frame is the stalled-writer case tested below.
        let wav = f.wav(0.1);
        let cancel = Arc::new(AtomicBool::new(false));
        let task = {
            let (pilot, cancel, wav) = (pilot.clone(), cancel.clone(), wav.clone());
            tokio::spawn(async move {
                pilot
                    .take(true, NANO, &wav, Some("en"), Some(&cancel))
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(500)).await;
        let pid = f.last_pid();
        let start = std::time::Instant::now();
        cancel.store(true, Ordering::SeqCst);
        let attempt = task.await.unwrap();
        let elapsed = start.elapsed();
        assert!(
            matches!(&attempt, Attempt::Done(Err(ParakeetError::Unavailable(m))) if m == "Transcription cancelled"),
            "{attempt:?}"
        );
        assert!(
            elapsed < Duration::from_millis(400),
            "cancel took {elapsed:?}"
        );
        assert_eq!(!running(pid), killed);
        assert_eq!(pilot.session.lock().await.worker.is_some(), !killed);
    }
}

#[tokio::test]
async fn worker_exits_when_app_exits() {
    // Teardown asks for bye and the worker exits.
    let f = fixture();
    let pilot = f.worker(OK);
    text(take(&pilot, &f.wav(1.0)).await);
    let pid = f.last_pid();
    pilot.shutdown().await;
    assert!(!running(pid));

    // A worker that ignores EOF is killed when the app's handle goes.
    let f = fixture();
    let pilot = f.script(LOADED, OK, "exec sleep 30");
    text(take(&pilot, &f.wav(1.0)).await);
    let pid = f.last_pid();
    drop(pilot);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while running(pid) && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!running(pid), "orphaned worker");
}

#[tokio::test]
async fn teardown_with_a_take_in_flight_cancels_it_and_stops_the_worker() {
    let f = fixture();
    let pilot = Arc::new(f.worker(FIRST_THEN_HANG));
    let wav = f.wav(1.0);
    let busy = {
        let (pilot, wav) = (pilot.clone(), wav.clone());
        tokio::spawn(async move { take(&pilot, &wav).await })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    let pid = f.last_pid();
    let start = std::time::Instant::now();
    pilot.shutdown().await;
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(!running(pid));
    assert!(matches!(
        busy.await.unwrap(),
        Attempt::Done(Err(ParakeetError::Unavailable(_)))
    ));
    // Nothing starts once the app is exiting.
    assert!(matches!(take(&pilot, &wav).await, Attempt::Done(Err(_))));
    assert_eq!(f.pids().len(), 1);
}

/// A cancel during the cold load ends the take cancelled, kills the half-
/// loaded worker and latches nothing; a take cancelled before it starts never
/// reaches Core ML even when the package is missing.
#[tokio::test]
async fn a_cancel_during_load_ends_the_take_without_falling_back() {
    let f = fixture();
    let pilot = Arc::new(f.script("exec sleep 30", OK, ""));
    let wav = f.wav(1.0);
    let cancel = Arc::new(AtomicBool::new(false));
    let task = {
        let (pilot, cancel, wav) = (pilot.clone(), cancel.clone(), wav.clone());
        tokio::spawn(async move {
            pilot
                .take(true, NANO, &wav, Some("en"), Some(&cancel))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    let pid = f.last_pid();
    let start = std::time::Instant::now();
    cancel.store(true, Ordering::SeqCst);
    let attempt = task.await.unwrap();
    assert!(
        start.elapsed() < Duration::from_millis(400),
        "{:?}",
        start.elapsed()
    );
    assert!(
        matches!(&attempt, Attempt::Done(Err(ParakeetError::Unavailable(_)))),
        "{attempt:?}"
    );
    assert!(!running(pid));
    let session = pilot.session.lock().await;
    assert!(session.worker.is_none());
    drop(session);
    assert!(
        pilot.serves(true, NANO, Some("en")),
        "a cancel retires nothing"
    );

    let f = fixture();
    std::fs::remove_file(f.models().join(MODEL.name)).unwrap();
    let pilot = f.worker(OK);
    let stopped = AtomicBool::new(true);
    let attempt = pilot
        .take(true, NANO, &f.wav(1.0), Some("en"), Some(&stopped))
        .await;
    assert!(
        matches!(&attempt, Attempt::Done(Err(ParakeetError::Unavailable(_)))),
        "{attempt:?}"
    );
}

/// A worker that stops reading stdin cannot wedge the take: the PCM write
/// gives way to the cancel, the worker is killed and the pilot retires.
#[tokio::test]
async fn a_worker_that_stops_reading_is_killed_on_cancel_and_retired() {
    let f = fixture();
    let pilot = Arc::new(f.script(&format!("{LOADED}; exec sleep 30"), OK, ""));
    let wav = f.wav(30.0);
    let cancel = Arc::new(AtomicBool::new(false));
    let task = {
        let (pilot, cancel, wav) = (pilot.clone(), cancel.clone(), wav.clone());
        tokio::spawn(async move {
            pilot
                .take(true, NANO, &wav, Some("en"), Some(&cancel))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    let pid = f.last_pid();
    let start = std::time::Instant::now();
    cancel.store(true, Ordering::SeqCst);
    let attempt = task.await.unwrap();
    assert!(
        start.elapsed() < Duration::from_millis(800),
        "{:?}",
        start.elapsed()
    );
    assert!(
        matches!(&attempt, Attempt::Done(Err(ParakeetError::Unavailable(_)))),
        "{attempt:?}"
    );
    assert!(!running(pid));
    assert!(matches!(take(&pilot, &wav).await, Attempt::Off));
    assert_eq!(f.pids().len(), 1);
}

#[tokio::test]
async fn a_worker_that_dies_between_takes_retires_the_pilot() {
    let f = fixture();
    let pilot = f.worker(OK);
    let wav = f.wav(1.0);
    assert_eq!(text(take(&pilot, &wav).await), "own words");
    let pid = f.last_pid();
    std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .unwrap();
    // Unreaped until the pilot looks, so `running` cannot tell; give it time to die.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(matches!(
        take(&pilot, &wav).await,
        Attempt::Fallback(Fallback::Lost)
    ));
    assert!(matches!(take(&pilot, &wav).await, Attempt::Off));
    assert_eq!(f.pids().len(), 1, "no respawn after a lost worker");
}

/// The first fallback stops the worker before Core ML loads for that take,
/// and the rest of the session runs on Core ML without a respawn.
#[tokio::test]
async fn fallback_leaves_one_model_resident() {
    let error_before = r#"echo "{\"v\":1,\"id\":\"$id\",\"type\":\"error\",\"code\":\"decode_failed\",\"first_token\":false}""#;
    let f = fixture();
    let pilot = f.worker(error_before);
    let wav = f.wav(1.0);
    assert!(pilot.serves(true, NANO, Some("en")));
    let coreml = AtomicBool::new(false);
    let outcome = pilot
        .take_or_load(
            true,
            false,
            NANO,
            &wav,
            Some("en"),
            None,
            || async { Ok(false) },
            || {
                let worker_gone = !running(f.last_pid());
                coreml.store(true, Ordering::SeqCst);
                async move {
                    assert!(worker_gone, "the worker exits before Core ML loads");
                    Ok(())
                }
            },
        )
        .await;
    assert!(outcome.is_none(), "this take runs on Core ML");
    assert!(
        coreml.load(Ordering::SeqCst),
        "Core ML loaded for the fallback"
    );
    assert!(
        !pilot.serves(true, NANO, Some("en")),
        "Core ML serves the rest of the session"
    );
    assert!(pilot.session.lock().await.worker.is_none());
    for _ in 0..2 {
        let outcome = pilot
            .take_or_load(
                true,
                true,
                NANO,
                &wav,
                Some("en"),
                None,
                || async { Ok(false) },
                || -> std::future::Ready<Result<(), ParakeetError>> {
                    panic!("Core ML is already loaded; the pilot does not load it again")
                },
            )
            .await;
        assert!(outcome.is_none());
    }
    assert_eq!(f.pids().len(), 1, "no respawn after the fallback");
}

/// Selecting another model stops the worker; it is not a fallback, so coming
/// back to Nano starts the worker again.
#[tokio::test]
async fn a_model_change_stops_the_worker_without_retiring() {
    let f = fixture();
    let pilot = f.worker(OK);
    let wav = f.wav(1.0);
    assert_eq!(text(take(&pilot, &wav).await), "own words");
    let pid = f.last_pid();
    pilot.release().await;
    assert!(!running(pid));
    assert!(pilot.serves(true, NANO, Some("en")));
    assert_eq!(text(take(&pilot, &wav).await), "own words");
    assert_eq!(f.pids().len(), 2);
}

/// App-level gates, against a mock app whose Parakeet root holds a stand-in
/// for the side-loaded model (right name and size, sparse).
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod app_level {
    use super::*;
    use crate::parakeet::preload::coreml_preload_skipped;
    use crate::parakeet::ParakeetManager;
    use tauri_plugin_store::StoreExt;

    fn app(root: &Path) -> tauri::App<tauri::test::MockRuntime> {
        let parakeet = root.join("parakeet");
        let models = parakeet.join(DIRECTORY);
        std::fs::create_dir_all(&models).unwrap();
        std::fs::File::create(models.join(MODEL.name))
            .unwrap()
            .set_len(MODEL.size)
            .unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = root.to_str().unwrap().into();
        tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .manage(ParakeetManager::new(parakeet))
            .build(context)
            .unwrap()
    }

    /// Start-up and model-change preloads both ask this before loading Core ML.
    #[test]
    fn flag_on_does_not_preload_coreml() {
        let root = tempfile::tempdir().unwrap();
        let app = app(root.path());
        let app = app.handle();
        let nano = [NANO, "cohere-transcribe-2-nano-full"];
        for model in nano {
            assert!(!coreml_preload_skipped(app, model), "flag off: as before");
        }
        let store = app.store("settings").unwrap();
        store.set(FLAG, true);
        for model in nano {
            assert!(coreml_preload_skipped(app, model), "{model}");
        }
        assert!(!coreml_preload_skipped(app, "parakeet-tdt-0.6b-v3"));
        let model = root
            .path()
            .join("parakeet")
            .join(DIRECTORY)
            .join(MODEL.name);
        std::fs::remove_file(model).unwrap();
        assert!(
            !coreml_preload_skipped(app, NANO),
            "no side-loaded model: Core ML as before"
        );
    }

    /// Automatic language is the empty choice: a desktop take then carries no
    /// language, which the worker cannot serve. Core ML preloads as with the
    /// flag off, no worker starts, and choosing a language makes the pilot
    /// active again.
    #[test]
    fn auto_language_keeps_coreml_preloaded_and_spawns_no_worker() {
        let root = tempfile::tempdir().unwrap();
        let app = app(root.path());
        let app = app.handle();
        let store = app.store("settings").unwrap();
        store.set(FLAG, true);
        store.set("speech_language", "");
        assert!(!coreml_preload_skipped(app, NANO));

        let f = fixture();
        let pilot = f.worker(OK);
        let wav = f.wav(1.0);
        let serving = pilot.serves(true, NANO, None);
        assert!(!serving);
        let outcome = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(pilot.take_or_load(
                serving,
                true,
                NANO,
                &wav,
                None,
                None,
                || async { Ok(false) },
                || -> std::future::Ready<Result<(), ParakeetError>> {
                    panic!("Core ML is preloaded; the pilot loads nothing")
                },
            ));
        assert!(outcome.is_none(), "the take runs on Core ML");
        assert!(f.pids().is_empty(), "no worker");

        store.set("speech_language", "ja");
        assert!(coreml_preload_skipped(app, NANO));
        assert!(pilot.serves(true, NANO, Some("ja")), "nothing was retired");
    }

    /// If eligibility flips off between executor preload-skip (`coreml_preloaded = false`)
    /// and manager execution (`serving = false`), the warm worker is released first and
    /// Core ML is loaded before falling through to Core ML transcription.
    #[tokio::test]
    async fn eligibility_flip_after_skipped_preload_releases_worker_and_loads_coreml() {
        let f = fixture();
        let pilot = f.worker(OK);
        let wav = f.wav(1.0);
        assert_eq!(text(take(&pilot, &wav).await), "own words");
        let pid = f.last_pid();
        assert!(running(pid), "worker is warm after first pilot take");

        let coreml_loaded = AtomicBool::new(false);
        let outcome = pilot
            .take_or_load(
                false,
                false,
                NANO,
                &wav,
                None,
                None,
                || async { Ok(false) },
                || {
                    let worker_gone = !running(pid);
                    coreml_loaded.store(true, Ordering::SeqCst);
                    async move {
                        assert!(worker_gone, "worker must exit before Core ML loads");
                        Ok(())
                    }
                },
            )
            .await;
        assert!(outcome.is_none(), "falls through to Core ML transcription");
        assert!(
            coreml_loaded.load(Ordering::SeqCst),
            "Core ML must be loaded when executor skipped preload"
        );
        assert!(pilot.session.lock().await.worker.is_none());
    }

    /// If a release or an `Attempt::Off` take arrives while a pilot take holds
    /// the session lock, Core ML does not load until the in-flight take finishes
    /// and its worker has exited.
    #[tokio::test]
    async fn deferred_release_waits_for_in_flight_take_before_loading_coreml() {
        let slow_ok = r#"sleep 0.4; echo "{\"v\":1,\"id\":\"$id\",\"type\":\"result\",\"text\":\"own words\",\"language\":\"en\",\"duration_ms\":50}""#;
        let f = fixture();
        let pilot = Arc::new(f.worker(slow_ok));
        let wav = f.wav(1.0);

        let pilot_in_flight = Arc::clone(&pilot);
        let wav_in_flight = wav.clone();
        let in_flight = tokio::spawn(async move { take(&pilot_in_flight, &wav_in_flight).await });

        // Wait until the worker is spawned and holding `session`.
        let deadline = Instant::now() + Duration::from_secs(3);
        while f.pids().is_empty() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let pid = f.last_pid();
        assert!(running(pid), "in-flight pilot worker must be running");

        let coreml_loaded = AtomicBool::new(false);
        let outcome = pilot
            .take_or_load(
                false,
                false,
                NANO,
                &wav,
                None,
                None,
                || async { Ok(false) },
                || {
                    let worker_gone = !running(pid);
                    coreml_loaded.store(true, Ordering::SeqCst);
                    async move {
                        assert!(
                            worker_gone,
                            "Core ML must not load while the in-flight Nano Metal worker is still running"
                        );
                        Ok(())
                    }
                },
            )
            .await;

        assert_eq!(text(in_flight.await.unwrap()), "own words");
        assert!(outcome.is_none(), "falls through to Core ML transcription");
        assert!(coreml_loaded.load(Ordering::SeqCst));
        assert!(pilot.session.lock().await.worker.is_none());
    }

    /// `release()` returns `true` even before any worker has ever spawned so
    /// disabling the pilot immediately preloads Core ML, and `lock_for_coreml_load`
    /// holds `session` so no pilot worker can spawn while Core ML is loading.
    #[tokio::test]
    async fn coreml_load_lock_blocks_worker_spawn_and_idle_release_returns_true() {
        let f = fixture();
        let pilot = Arc::new(f.worker(OK));
        let wav = f.wav(1.0);

        assert!(
            pilot.release().await,
            "idle release with no spawned worker confirms Core ML may preload"
        );

        let guard = pilot.lock_for_coreml_load(None).await.unwrap();
        let pilot_bg = Arc::clone(&pilot);
        let wav_bg = wav.clone();
        let bg = tokio::spawn(async move { take(&pilot_bg, &wav_bg).await });

        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            f.pids().is_empty(),
            "pilot must not spawn a worker while Core ML holds the load lock"
        );
        drop(guard);

        assert_eq!(text(bg.await.unwrap()), "own words");
        assert_eq!(f.pids().len(), 1);
    }
}
