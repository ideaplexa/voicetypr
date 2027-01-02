use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tinyasr::Event;

use super::*;
use crate::tinyasr::live::{AUTO_MAX, LEAD, RATE};
use crate::transcription::request::CancellationToken;
use crate::transcription::stream::StreamSessionGate;

#[tokio::test]
async fn auto_replays_what_it_held_back_once_the_language_is_clear() {
    let heard = Arc::new(AtomicUsize::new(0));
    let mut take = Take::start(
        "auto",
        Scripted {
            language_at: 3 * RATE,
            heard: heard.clone(),
            ..Default::default()
        },
    );
    take.speak(2);
    take.caught_up();
    assert_eq!(heard.load(Ordering::SeqCst), 0, "no session yet");
    take.speak(2);
    take.stop();
    let result = take.result_for("auto", &CancellationToken::new()).await;
    assert_eq!(result.unwrap().language, "bn");
    assert_eq!(heard.load(Ordering::SeqCst), LEAD + 4 * RATE);
}

#[tokio::test]
async fn auto_without_a_clear_language_leaves_the_take_to_the_recording() {
    // Key-up before it settles, and a take that never does.
    for seconds in [2, AUTO_MAX / RATE + 1] {
        let heard = Arc::new(AtomicUsize::new(0));
        let script = Scripted {
            heard: heard.clone(),
            ..Default::default()
        };
        let mut take = Take::start("auto", script);
        take.speak(seconds);
        if seconds <= AUTO_MAX / RATE {
            take.caught_up();
        }
        take.sink.finalize(0);
        let result = take.result_for("auto", &CancellationToken::new()).await;
        assert_eq!(result, None, "{seconds} s");
        assert_eq!(heard.load(Ordering::SeqCst), 0, "no session");
        assert!(take.partials().is_empty());
    }
}

#[tokio::test]
async fn a_final_is_taken_once_and_only_for_the_same_request() {
    let finished = || {
        let mut take = Take::start("en", Scripted::default());
        take.speak(1);
        take.stop();
        take
    };
    let cancel = CancellationToken::new();

    let take = finished();
    assert!(take.result().await.is_some());
    assert_eq!(take.result().await, None, "already taken");

    let take = finished();
    assert_eq!(take.result_for("bn", &cancel).await, None, "language");

    let take = finished();
    let other = |_: &str| vec!["Another".to_string()];
    let result = take.finals.take(TAKE, "en", other, &cancel).await;
    assert_eq!(result, None, "dictionary");

    let take = finished();
    let phrases = |_: &str| vec!["Voicetypr".to_string()];
    let result = take.finals.take(TAKE + 1, "en", phrases, &cancel).await;
    assert_eq!(result, None, "another take");
    assert!(take.result().await.is_some(), "still its own take's");
}

#[tokio::test]
async fn cancelling_the_wait_stops_a_session_still_finishing() {
    let alive = Arc::new(AtomicUsize::new(0));
    let mut take = Take::start(
        "en",
        Scripted {
            push: settling(Duration::from_millis(30)),
            alive: alive.clone(),
            ..Default::default()
        },
    );
    take.speak(2);
    take.stop();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let began = Instant::now();
    assert_eq!(take.result_for("en", &cancel).await, None);
    wait_until(|| alive.load(Ordering::SeqCst) == 0);
    assert!(began.elapsed() < Duration::from_millis(400));
}

#[test]
fn a_new_take_forgets_only_abandoned_ones() {
    let finals = Finals::default();
    let stop = || Arc::new(AtomicBool::new(false));
    let (gone, queued) = (stop(), stop());
    let _one = finals.register(1, "en", gone.clone(), |_| false);
    let _two = finals.register(2, "en", queued.clone(), |_| false);
    let _three = finals.register(3, "en", stop(), |older| older == 1);
    assert!(!finals.contains(1) && finals.contains(2) && finals.contains(3));
    assert!(gone.load(Ordering::SeqCst), "its session ends");
    assert!(
        !queued.load(Ordering::SeqCst),
        "a queued take keeps its own"
    );
    finals.discard(2);
    assert!(!finals.contains(2));
    assert!(queued.load(Ordering::SeqCst), "discard ends its session");
}

#[tokio::test]
async fn unloading_during_or_after_finish_rejects_the_final() {
    // Revoked right inside finish() never publishes a final.
    let revoked_in_finish = Arc::new(AtomicBool::new(false));
    let trip = revoked_in_finish.clone();
    let mut take = Take::start(
        "en",
        Scripted {
            revoked: revoked_in_finish,
            finish: Box::new(move || {
                trip.store(true, Ordering::SeqCst);
                vec![Event::Commit(words("late text."))]
            }),
            ..Default::default()
        },
    );
    take.speak(1);
    take.stop();
    assert_eq!(take.result().await, None, "revoked during finish");

    // Revoked after finish() while waiting in FINALS is rejected on take().
    let revoked_after = Arc::new(AtomicBool::new(false));
    let mut take = Take::start(
        "en",
        Scripted {
            revoked: revoked_after.clone(),
            ..Default::default()
        },
    );
    take.speak(1);
    take.stop();
    revoked_after.store(true, Ordering::SeqCst);
    assert_eq!(take.result().await, None, "revoked after finish");
}

fn committing_by_language() -> (Arc<Mutex<String>>, Push, Finish) {
    let current = Arc::new(Mutex::new(String::new()));
    let push_current = current.clone();
    let finish_current = current.clone();
    let mut emitted = 0usize;
    let mut partial_emitted = false;
    let mut session = String::new();
    let push = Box::new(move |heard: usize| {
        let language = push_current.lock().unwrap().clone();
        if language != session {
            session = language.clone();
            emitted = 0;
            partial_emitted = false;
        }
        if heard > 0 && !partial_emitted {
            partial_emitted = true;
            return vec![Event::Partial {
                open: words(&format!("{language}-t")),
                tail: Vec::new(),
            }];
        }
        let want = heard / (RATE / 2);
        if want > emitted {
            emitted = want;
            vec![Event::Commit(words(&format!("{language}-{emitted}")))]
        } else {
            Vec::new()
        }
    });
    let finish = Box::new(move || {
        let language = finish_current.lock().unwrap().clone();
        vec![Event::Commit(words(&format!("{language}-end")))]
    });
    (current, push, finish)
}

#[tokio::test]
async fn auto_locks_after_one_second_of_speech() {
    let (current, push, finish) = committing_by_language();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let mut take = Take::start(
        "auto",
        Scripted {
            sign_language: true,
            speech: true,
            current,
            opened: opened.clone(),
            push,
            finish,
            ..Default::default()
        },
    );
    take.speak_signed(1_250, true);
    take.caught_up();
    take.stop();
    let result = take
        .result_for("auto", &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.language, "en");
    assert_eq!(*opened.lock().unwrap(), ["en"]);
    assert!(result.text.starts_with("en-"), "{}", result.text);
}

#[tokio::test]
async fn pause_switch_commits_are_monotonic_and_replay_from_pause() {
    let (current, push, finish) = committing_by_language();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let session_heard = Arc::new(Mutex::new(Vec::new()));
    let mut take = Take::start(
        "auto",
        Scripted {
            sign_language: true,
            speech: true,
            current,
            opened: opened.clone(),
            session_heard: session_heard.clone(),
            push,
            finish,
            ..Default::default()
        },
    );
    take.speak_signed(1_200, true);
    take.silence(600);
    take.speak_signed(2_000, false);
    take.caught_up();
    take.stop();
    let result = take
        .result_for("auto", &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(*opened.lock().unwrap(), ["en", "bn"]);
    assert_eq!(result.language, "bn");
    assert!(result.text.starts_with("en-"), "{}", result.text);
    assert!(result.text.contains("en-end"), "{}", result.text);
    assert!(result.text.contains("bn-"), "{}", result.text);
    assert!(result.text.contains("bn-end"), "{}", result.text);
    let heard = session_heard.lock().unwrap();
    assert_eq!(heard.len(), 2);
    let total = (1_200 + 600 + 2_000) * 16;
    assert!(
        heard[0] < total,
        "first session heard the whole take: {heard:?}"
    );
    assert!(
        heard[1] > 1_000 * 16,
        "second session did not replay: {heard:?}"
    );
    let partials = take.partials();
    assert!(partials
        .iter()
        .any(|(committed, _)| committed.contains("en-")));
    assert!(partials
        .iter()
        .any(|(committed, _)| committed.contains("bn-")));
    // The new stretch's tentative and committed preview both follow a space.
    let combined: Vec<String> = partials
        .iter()
        .map(|(committed, tentative)| format!("{committed}{tentative}"))
        .collect();
    assert!(
        combined.iter().any(|shown| shown.contains("en-end bn-t")),
        "{combined:?}"
    );
    assert!(
        partials
            .iter()
            .any(|(committed, _)| committed.contains("en-end bn-")),
        "{partials:?}"
    );
    assert!(partials
        .iter()
        .all(|(committed, _)| !committed.contains("en-endbn")));
    for pair in partials.windows(2) {
        assert!(StreamSessionGate::assert_committed_monotonic(
            &pair[0].0, &pair[1].0
        ));
    }
}

#[tokio::test]
async fn short_stretches_keep_the_current_language() {
    let (current, push, finish) = committing_by_language();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let session_heard = Arc::new(Mutex::new(Vec::new()));
    let mut take = Take::start(
        "auto",
        Scripted {
            sign_language: true,
            speech: true,
            current,
            opened: opened.clone(),
            session_heard: session_heard.clone(),
            push,
            finish,
            ..Default::default()
        },
    );
    take.speak_signed(1_200, true);
    take.silence(600);
    take.speak_signed(500, false);
    take.silence(600);
    take.caught_up();
    take.stop();
    let result = take
        .result_for("auto", &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(*opened.lock().unwrap(), ["en"]);
    assert_eq!(result.language, "en");
    assert!(result.text.starts_with("en-"), "{}", result.text);
    assert!(!result.text.contains("bn-"), "{}", result.text);
    // No pause audio is fed twice when every stretch stays in one language.
    let heard = session_heard.lock().unwrap();
    assert_eq!(heard.as_slice(), [LEAD + (1_200 + 600 + 500 + 600) * 16]);
}

#[tokio::test]
async fn a_non_switching_pause_feeds_each_sample_once() {
    let (current, push, finish) = committing_by_language();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let session_heard = Arc::new(Mutex::new(Vec::new()));
    let mut take = Take::start(
        "auto",
        Scripted {
            sign_language: true,
            speech: true,
            current,
            opened: opened.clone(),
            session_heard: session_heard.clone(),
            push,
            finish,
            ..Default::default()
        },
    );
    take.speak_signed(1_200, true);
    take.silence(600);
    take.speak_signed(1_200, true);
    take.caught_up();
    take.stop();
    let result = take
        .result_for("auto", &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(*opened.lock().unwrap(), ["en"]);
    assert!(result.text.starts_with("en-"), "{}", result.text);
    let heard = session_heard.lock().unwrap();
    assert_eq!(heard.as_slice(), [LEAD + (1_200 + 600 + 1_200) * 16]);
}

#[tokio::test]
async fn ambiguous_stretch_stays_on_the_current_language() {
    let (current, push, finish) = committing_by_language();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let mut take = Take::start(
        "auto",
        Scripted {
            sign_language: true,
            speech: true,
            current,
            opened: opened.clone(),
            push,
            finish,
            ..Default::default()
        },
    );
    take.speak_signed(1_200, true);
    take.silence(600);
    take.speak_mixed(1_500);
    take.silence(600);
    take.caught_up();
    take.stop();
    let result = take
        .result_for("auto", &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(*opened.lock().unwrap(), ["en"]);
    assert_eq!(result.language, "en");
    assert!(result.text.starts_with("en-"), "{}", result.text);
    assert!(!result.text.contains("bn-"), "{}", result.text);
}

#[tokio::test]
async fn cancelling_after_a_switch_keeps_committed_monotonic() {
    let (current, push, finish) = committing_by_language();
    let opened = Arc::new(Mutex::new(Vec::new()));
    let mut take = Take::start(
        "auto",
        Scripted {
            sign_language: true,
            speech: true,
            current,
            opened: opened.clone(),
            push,
            finish,
            ..Default::default()
        },
    );
    take.speak_signed(1_200, true);
    take.silence(600);
    take.speak_signed(1_200, false);
    wait_until(|| opened.lock().unwrap().len() == 2);
    take.caught_up();
    take.sink.cancel();
    let shown = take.shown.lock().unwrap().len();
    take.speak(1);
    take.sink.finalize(0);
    assert_eq!(
        take.result_for("auto", &CancellationToken::new()).await,
        None
    );
    let partials = take.partials();
    for pair in partials.windows(2) {
        assert!(StreamSessionGate::assert_committed_monotonic(
            &pair[0].0, &pair[1].0
        ));
    }
    let events = take.shown.lock().unwrap();
    assert_eq!(events.len(), shown);
    assert!(matches!(
        events.last(),
        Some(TranscriptionStreamEvent::Cancelled { .. })
    ));
}
