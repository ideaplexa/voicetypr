//! Takes past the encoder's 35 s: chunked on the one worker, or Core ML.

use super::super::long_take::transcribe;
use super::super::package::MAX_AUDIO_SAMPLES;
use super::*;
use std::sync::atomic::AtomicU8;

/// Past one encoder window, and short enough for the byte-at-a-time stand-in.
const LONG_SECONDS: f32 = 36.0;
const LONG_SAMPLES: usize = 36 * 16_000;

/// Answers the stand-in's `k`th take with `part<k>`, noting its sample count.
fn numbered(f: &Fixture) -> String {
    format!(
        r#"k=$((k+1)); echo "$n" >> '{}'; echo "{{\"v\":1,\"id\":\"$id\",\"type\":\"result\",\"text\":\"part$k\",\"stats\":{{\"frames\":51,\"tokens\":3,\"passes\":2,\"accepted\":2,\"spec\":true,\"encode_us\":1000,\"decode_us\":2000}}}}""#,
        f.dir.path().join("samples").display()
    )
}

fn sent(f: &Fixture) -> Vec<usize> {
    std::fs::read_to_string(f.dir.path().join("samples"))
        .map(|s| s.lines().map(|l| l.parse().unwrap()).collect())
        .unwrap_or_default()
}

#[tokio::test]
async fn a_long_take_is_chunked_on_one_warm_worker_and_joined() {
    let f = fixture();
    let pilot = f.worker(&numbered(&f));
    let wav = f.wav(LONG_SECONDS);
    for (language, expected) in [("en", "part1 part2"), ("ja", "part3part4")] {
        let attempt = pilot.take(true, NANO, &wav, Some(language), None).await;
        let Attempt::Done(Ok(ParakeetResponse::Transcription { text, duration, .. })) = attempt
        else {
            panic!("expected an own take, got {attempt:?}");
        };
        assert_eq!(text, expected);
        assert_eq!(duration, Some(LONG_SECONDS));
    }
    let samples = sent(&f);
    assert_eq!(samples.len(), 4);
    assert_eq!(samples[0] + samples[1], LONG_SAMPLES);
    assert!(samples
        .iter()
        .all(|&n| n <= voicetypr_speech::chunking::COHERE_MAX_SAMPLES));

    let pcm = read_audio(&wav).unwrap();
    let mut session = pilot.session.lock().await;
    let worker = session.worker.as_mut().unwrap();
    let output = transcribe(worker, &pcm, "zh", || false).await.unwrap();
    assert_eq!(output.text, "part5part6");
    let s = output.stats;
    assert_eq!(
        (s.frames, s.tokens, s.passes, s.accepted, s.spec),
        (102, 6, 4, 4, true)
    );
    assert_eq!((s.encode_us, s.decode_us), (2000, 4000));
    assert_eq!(f.pids().len(), 1, "one resident worker for every chunk");
}

#[tokio::test]
async fn a_failed_later_chunk_discards_the_text_and_falls_back() {
    let refused = r#"echo "{\"v\":1,\"id\":\"$id\",\"type\":\"first_token\"}"; echo "{\"v\":1,\"id\":\"$id\",\"type\":\"error\",\"code\":\"decode_limit\",\"first_token\":true}""#;
    let crashed = r#"echo "{\"v\":1,\"id\":\"$id\",\"type\":\"first_token\"}"; exit 3"#;
    for (failure, reason) in [(refused, Fallback::Refused), (crashed, Fallback::Lost)] {
        let f = fixture();
        let pilot = f.worker(&format!(
            "if [ \"$k\" = 1 ]; then {failure}; else {}; fi",
            numbered(&f)
        ));
        let attempt = take(&pilot, &f.wav(LONG_SECONDS)).await;
        assert!(
            matches!(attempt, Attempt::Fallback(r) if r == reason),
            "{attempt:?}"
        );
        assert_eq!(sent(&f).len(), 1, "chunk 0 had succeeded");
        assert!(!running(f.last_pid()), "gone before Core ML loads");
        assert!(matches!(take(&pilot, &f.wav(1.0)).await, Attempt::Off));
    }
}

/// The stop turns true only once chunk 0's result has been read: its first
/// look after the stand-in marks the chunk blocks past the reply, so the reply
/// is already queued and the next look is the one before chunk 1.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_between_chunks_sends_no_more_and_keeps_the_worker() {
    let f = fixture();
    let marker = f.dir.path().join("answering");
    let pilot = f.worker(&format!(
        "if [ \"$k\" = 1 ]; then touch '{}'; sleep 0.3; fi; {}",
        marker.display(),
        numbered(&f)
    ));
    assert_eq!(text(take(&pilot, &f.wav(1.0)).await), "part1");
    let pcm = read_audio(&f.wav(LONG_SECONDS)).unwrap();
    let looks = AtomicU8::new(0);
    let stop = || {
        if !marker.exists() {
            return false;
        }
        if looks.fetch_add(1, Ordering::SeqCst) > 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(800));
        false
    };
    let mut session = pilot.session.lock().await;
    let worker = session.worker.as_mut().unwrap();
    let outcome = transcribe(worker, &pcm, "en", stop).await;
    assert!(matches!(outcome, Err(Failure::Cancelled)), "{outcome:?}");
    assert_eq!(sent(&f).len(), 2, "the warm-up take and chunk 0 only");
    assert!(worker.alive());
    drop(session);
    assert_eq!(text(take(&pilot, &f.wav(1.0)).await), "part3");
    assert_eq!(f.pids().len(), 1);
}

/// Only the header declares the length, so nothing near 115 MB is written.
#[tokio::test]
async fn a_take_over_thirty_minutes_uses_coreml() {
    let f = fixture();
    let pilot = f.worker(OK);
    let wav = f.wav(1.0);
    let mut bytes = std::fs::read(&wav).unwrap();
    let data = bytes.windows(4).position(|w| w == b"data").unwrap();
    let declared = (MAX_AUDIO_SAMPLES as u32 + 1) * 2;
    bytes[data + 4..data + 8].copy_from_slice(&declared.to_le_bytes());
    let long = f.dir.path().join("over-cap.wav");
    std::fs::write(&long, bytes).unwrap();
    assert!(matches!(
        take(&pilot, &long).await,
        Attempt::Fallback(Fallback::TooLong)
    ));
    assert!(f.pids().is_empty(), "no worker for a take over the cap");
    assert!(matches!(take(&pilot, &wav).await, Attempt::Off));
}
