//! The CPU pilot (Windows x64) against the same scripted stand-in: it admits
//! only a CPU worker, the Metal pilot never does, and with no Core ML behind it
//! a failure is a typed error that retires nothing.

use super::super::platform::Backend;
use super::*;

/// The stand-in, reporting `backend` on its `ready` line.
fn reporting(f: &Fixture, backend: &str, on_transcribe: &str, pilot: Backend) -> NanoMetal {
    let mut nano = f.worker(on_transcribe);
    let script = f.dir.path().join("cohere-worker");
    let body = std::fs::read_to_string(&script).unwrap();
    let ready = format!(r#""backend":"{backend}""#);
    std::fs::write(&script, body.replace(r#""backend":"metal""#, &ready)).unwrap();
    nano.backend = Some(pilot);
    nano
}

async fn cpu_take(pilot: &NanoMetal, wav: &Path) -> Result<ParakeetResponse, ParakeetError> {
    pilot
        .take_without_fallback(true, NANO, wav, Some("en"), None, || async {})
        .await
}

#[tokio::test]
async fn only_the_targets_own_backend_is_admitted() {
    for (pilot, worker, admitted) in [
        (Backend::Cpu, "cpu", true),
        (Backend::Cpu, "metal", false),
        (Backend::Metal, "cpu", false),
    ] {
        let f = fixture();
        let nano = reporting(&f, worker, OK, pilot);
        let attempt = take(&nano, &f.wav(1.0)).await;
        if admitted {
            assert_eq!(text(attempt), "own words");
        } else {
            assert!(
                matches!(attempt, Attempt::Fallback(Fallback::Load)),
                "{pilot:?} with a {worker} worker: {attempt:?}"
            );
            assert!(!running(f.last_pid()), "the refused worker is killed");
        }
    }
}

#[test]
fn an_unadmitted_cpu_starts_no_worker() {
    let f = fixture();
    let nano = reporting(&f, "cpu", OK, Backend::Cpu);
    let wav = f.wav(1.0);
    // The override is per thread: a current-thread runtime polls on this one.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let attempt = crate::onnx_runtime::without_cpu(|| runtime.block_on(take(&nano, &wav)));
    assert!(matches!(attempt, Attempt::Fallback(Fallback::Load)));
    assert!(f.pids().is_empty());
}

/// A crash is a typed error, not a session-long retirement: the next take
/// starts a fresh worker. A worker that died between takes is replaced at once.
#[tokio::test]
async fn a_lost_cpu_worker_is_replaced() {
    let f = fixture();
    let crash_once = format!(
        r#"if [ -e '{0}' ]; then {OK}; else : > '{0}'; exit 3; fi"#,
        f.dir.path().join("crashed").display()
    );
    let nano = reporting(&f, "cpu", &crash_once, Backend::Cpu);
    let wav = f.wav(1.0);
    assert!(matches!(
        cpu_take(&nano, &wav).await,
        Err(ParakeetError::Unavailable(_))
    ));
    assert!(!running(f.last_pid()));
    assert!(nano.serves(true, NANO, Some("en")), "nothing is retired");
    assert!(cpu_take(&nano, &wav).await.is_ok());

    let pid = f.last_pid();
    std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(cpu_take(&nano, &wav).await.is_ok());
    assert_eq!(f.pids().len(), 3);
    nano.shutdown().await;
    assert!(!running(f.last_pid()), "no orphan after exit");
}
