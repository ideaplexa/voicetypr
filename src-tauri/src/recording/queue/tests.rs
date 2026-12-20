//! The dictation queue's rules, each as a user would see it fail.
use super::*;
use crate::commands::audio::begin_recording_generation;
use crate::insertion::voice_keys::Focus;
use std::time::Duration;
use tauri::test::MockRuntime;

type App = tauri::App<MockRuntime>;

/// The pill's feedback path reads the settings store, so the app has one, in
/// a folder of its own.
fn app(limit: usize) -> App {
    static ROOT: std::sync::LazyLock<tempfile::TempDir> =
        std::sync::LazyLock::new(|| tempfile::tempdir().unwrap());
    app_in(limit, ROOT.path())
}

/// An app whose data folder no other test writes to.
fn app_in(limit: usize, root: &std::path::Path) -> App {
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = root.to_str().unwrap().into();
    tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .manage(AppState::new().with_take_limit(limit))
        .build(context)
        .unwrap()
}

/// A take started and stopped the way the hotkey does it: begun, claimed by
/// this app's start, then off the mic and into the queue. Done under one lock,
/// so another test's start cannot retire it in between.
fn stopped_take(app: &App) -> (u64, Ticket) {
    let generation = begin_recording_generation();
    let state = app.state::<AppState>();
    state.begin_take_cancellation(generation);
    let token = state.cancellation_for(generation);
    {
        let mut queue = queue();
        let record = queue.takes.entry(generation).or_default();
        record.owner = state.take_owner;
        record.cancellation = Some(token);
        record.phase = Phase::Waiting;
    }
    let ticket = Ticket {
        generation,
        notify: Box::new(|| {}),
    };
    (generation, ticket)
}

/// Background writes on a loaded Windows runner can take seconds: wait for the
/// condition, and fail only past a deadline no healthy run comes near.
async fn settles_within<F: std::future::Future>(future: F) -> Option<F::Output> {
    tokio::time::timeout(Duration::from_secs(30), future)
        .await
        .ok()
}

fn lifecycle() -> std::sync::MutexGuard<'static, ()> {
    crate::tests::RECORDING_LIFECYCLE_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn record(phase: Phase, owner: u64) -> Record {
    Record {
        owner,
        phase,
        ..Record::default()
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_newer_take_that_transcribes_first_still_lands_after_the_older_one() {
    let _lifecycle = lifecycle();
    let app = app(MAX_LIMIT);
    let (older, older_ticket) = stopped_take(&app);
    let (newer, _newer_ticket) = stopped_take(&app);
    // The newer take is transcribed first (a cloud engine, say).
    set_phase(app.handle(), newer, Phase::Transcribing);
    let handle = app.handle().clone();
    let landing = tokio::spawn(async move { wait_to_land(&handle, newer, Landing::Text).await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        !landing.is_finished(),
        "the newer take landed before the older one"
    );
    assert!(is_alive(older));
    drop(older_ticket); // The older take is delivered.
    assert_eq!(
        settles_within(landing).await.map(Result::unwrap),
        Some(true)
    );
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn takes_transcribe_one_at_a_time_in_start_order() {
    let _lifecycle = lifecycle();
    let app = app(MAX_LIMIT);
    let (older, _older_ticket) = stopped_take(&app);
    let (newer, _newer_ticket) = stopped_take(&app);
    assert!(wait_to_transcribe(app.handle(), older).await);
    let handle = app.handle().clone();
    let second = tokio::spawn(async move { wait_to_transcribe(&handle, newer).await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!second.is_finished(), "two takes transcribed at once");
    // Older text is ready (it now waits only to land): the newer take may go.
    set_phase(app.handle(), older, Phase::Ready);
    assert_eq!(settles_within(second).await.map(Result::unwrap), Some(true));
}

#[test]
fn a_start_is_refused_once_five_takes_are_unfinished_and_says_how_many() {
    let mut queue = Queue::default();
    for generation in 1..=4 {
        queue.takes.insert(generation, record(Phase::Waiting, 9));
    }
    assert_eq!(admission_at(&queue, 9, MAX_LIMIT), Admission::Open);
    queue.takes.insert(5, record(Phase::Transcribing, 9));
    assert_eq!(admission_at(&queue, 9, MAX_LIMIT), Admission::Full(5));
    // Another app state's takes and a take on the mic never count.
    queue.takes.insert(6, record(Phase::Waiting, 10));
    queue.takes.insert(7, record(Phase::Recording, 9));
    assert_eq!(admission_at(&queue, 9, MAX_LIMIT), Admission::Full(5));
    // The outcome names the count for "N dictations still finishing".
    let outcome =
        crate::outcome::Outcome::Ignored(crate::outcome::Ignored::QueueFull { unfinished: 5 });
    assert!(matches!(
        outcome,
        crate::outcome::Outcome::Ignored(crate::outcome::Ignored::QueueFull { unfinished: 5 })
    ));
}

#[test]
fn the_shipped_limit_refuses_a_start_while_one_take_is_transcribing() {
    assert_eq!(SHIPPED_LIMIT, 5);
    assert_eq!(parse_limit(None), 5);
    assert_eq!(parse_limit(Some("3")), 3);
    assert_eq!(parse_limit(Some("9")), MAX_LIMIT);
    assert_eq!(parse_limit(Some("0")), 1);
    assert_eq!(parse_limit(Some("many")), 5);
    let mut queue = Queue::default();
    queue.takes.insert(1, record(Phase::Transcribing, 9));
    assert_eq!(admission_at(&queue, 9, 1), Admission::Full(1));
    assert_eq!(
        press_at(&queue, 9, 1, RecordingState::Transcribing, 1),
        Press::Full(1)
    );
    assert_eq!(
        press_at(&queue, 9, MAX_LIMIT, RecordingState::Transcribing, 1),
        Press::Start
    );
    assert_eq!(
        press_at(&queue, 9, MAX_LIMIT, RecordingState::Stopping, 1),
        Press::StartWhenMicFree
    );
    // Finishing work the queue does not own (a kept retry) is refused as before.
    assert_eq!(
        press_at(
            &Queue::default(),
            9,
            MAX_LIMIT,
            RecordingState::Transcribing,
            1
        ),
        Press::StillFinishing
    );
}

/// Frame 12: at the shipped limit the fifth unfinished take refuses a start
/// with "Wait for one to finish", never the still-finishing press.
#[test]
fn the_shipped_limit_takes_five_and_then_says_wait_for_one_to_finish() {
    let mut queue = Queue::default();
    for generation in 1..=4 {
        queue.takes.insert(generation, record(Phase::Waiting, 9));
    }
    assert_eq!(admission_at(&queue, 9, SHIPPED_LIMIT), Admission::Open);
    queue.takes.insert(5, record(Phase::Transcribing, 9));
    assert_eq!(admission_at(&queue, 9, SHIPPED_LIMIT), Admission::Full(5));
    assert_eq!(
        refusal(SHIPPED_LIMIT, 5),
        crate::outcome::Ignored::QueueFull { unfinished: 5 }
    );
    assert_eq!(refusal(1, 1), crate::outcome::Ignored::StillFinishing);
}

#[test]
fn cancelling_a_waiting_take_lets_the_takes_behind_it_go_on() {
    let mut queue = Queue::default();
    for generation in [1, 2, 3] {
        queue.takes.insert(generation, record(Phase::Waiting, 9));
    }
    queue.set_phase(1, Phase::Transcribing);
    assert!(queue.cancel(9, 2).is_some());
    assert!(!queue.alive(2));
    assert_eq!(queue.transcribe_turn(2), Turn::Gone);
    // Take 3 waits only for take 1 now.
    assert_eq!(queue.transcribe_turn(3), Turn::Wait);
    queue.set_phase(1, Phase::Ready);
    assert_eq!(queue.transcribe_turn(3), Turn::Go);
    assert_eq!(queue.land_turn(3), Turn::Wait);
    queue.settle(1, false);
    assert_eq!(queue.land_turn(3), Turn::Go);
    assert_eq!(
        queue
            .rows(9)
            .iter()
            .map(|r| r.generation)
            .collect::<Vec<_>>(),
        [3]
    );
    // A take whose paste is being posted cannot be cancelled into a half-delivered state.
    queue.set_phase(3, Phase::Delivering);
    assert_eq!(queue.commit(3, false, Verdict::Paste, 4), Commit::Paste);
    assert!(queue.cancel(9, 3).is_none());
}

#[test]
fn escape_cancels_the_take_on_the_mic_first_then_the_newest_waiting_take() {
    let mut queue = Queue::default();
    queue.takes.insert(1, record(Phase::Transcribing, 9));
    queue.takes.insert(2, record(Phase::Waiting, 9));
    queue.takes.insert(3, record(Phase::Recording, 9));
    assert_eq!(
        escape_target_at(&queue, 9, RecordingState::Recording, 3),
        EscapeTarget::Current
    );
    // Take 3 was cancelled; nothing is on the mic.
    queue.takes.remove(&3);
    assert_eq!(
        escape_target_at(&queue, 9, RecordingState::Idle, 3),
        EscapeTarget::Queued(2)
    );
    // The newest take itself is transcribing: the ordinary cancel.
    assert_eq!(
        escape_target_at(&queue, 9, RecordingState::Transcribing, 2),
        EscapeTarget::Current
    );
    queue.cancel(9, 2);
    queue.cancel(9, 1);
    assert_eq!(
        escape_target_at(&queue, 9, RecordingState::Idle, 3),
        EscapeTarget::Nothing
    );
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn every_way_a_take_ends_takes_it_out_of_the_queue() {
    let _lifecycle = lifecycle();
    let app = app(MAX_LIMIT);
    let state = app.state::<AppState>();
    // An error: the task returns early, dropping its ticket.
    let (failed, ticket) = stopped_take(&app);
    let task = tokio::spawn(async move {
        let _ticket = ticket;
        Err::<(), &str>("engine failed")
    });
    let _ = task.await;
    assert!(!is_alive(failed));
    // Kept: the task hands its audio off and finishes normally.
    let (kept, ticket) = stopped_take(&app);
    tokio::spawn(async move { drop(ticket) }).await.unwrap();
    assert!(!is_alive(kept));
    // Cancel: a row's × aborts the take's tracked task mid-wait.
    let (cancelled, ticket) = stopped_take(&app);
    let (dropped, aborted) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        let _ticket = ticket;
        let _dropped = dropped;
        std::future::pending::<()>().await;
    });
    track_task(cancelled, task).unwrap();
    assert!(cancel(app.handle(), cancelled));
    assert!(state.is_take_cancelled(cancelled));
    assert!(
        settles_within(aborted)
            .await
            .is_some_and(|sent| sent.is_err()),
        "the × aborts the take's task"
    );
    assert!(!is_alive(cancelled));
    assert_eq!(admission(&state), Admission::Open);
    assert!(!has_unfinished(&state));
}

#[test]
fn only_user_discard_blocks_a_ready_result_at_the_commit_boundary() {
    let mut q = Queue::default();
    let token = CancellationToken::new();
    let mut take = record(Phase::Delivering, 1);
    take.cancellation = Some(token.clone());
    q.takes.insert(7, take);
    token.time_out();
    assert_eq!(q.commit(7, true, Verdict::Paste, 7), Commit::Paste);
    let mut take = record(Phase::Delivering, 1);
    take.cancellation = Some(token.clone());
    q.takes.insert(8, take);
    token.cancel();
    assert_eq!(q.commit(8, true, Verdict::Paste, 8), Commit::Cancelled);
    assert!(!q.takes[&8].committed);
}

#[tokio::test]
async fn row_cancel_does_not_consume_an_unrelated_start_in_validation() {
    const CHILD: &str = "VOICETYPR_QUEUE_ROW_CANCEL_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "recording::queue::tests::row_cancel_does_not_consume_an_unrelated_start_in_validation", "--nocapture"])
            .env(CHILD, "1").output().unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("running 1 test"),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    use crate::commands::audio::RecorderState;
    use crate::recording::{secure_input::StartPermit, start_source::StartSource};
    let app = app(MAX_LIMIT);
    app.manage(RecorderState(std::sync::Mutex::new(
        crate::audio::recorder::AudioRecorder::new(),
    )));
    let app = app.handle();
    let state = app.state::<AppState>();
    let claim = || {
        state
            .pending_start
            .claim(
                &state,
                StartSource::Hotkey,
                StartPermit::capture_state(&state),
            )
            .unwrap()
    };
    let processing = || {
        let generation = claim().publish(app).unwrap().unwrap().0;
        state
            .transition_recording_state(RecordingState::Recording)
            .unwrap();
        state
            .transition_recording_state(RecordingState::Stopping)
            .unwrap();
        let ticket = stopped(app, generation).unwrap();
        state
            .transition_recording_state(RecordingState::Transcribing)
            .unwrap();
        (generation, ticket)
    };
    let (older, _older_ticket) = processing();
    let (a, ticket) = processing();
    let b = claim();
    commands::cancel_dictation_take(app.clone(), a)
        .await
        .unwrap();
    assert!(state.is_take_cancelled(a));
    assert_eq!(commit_delivery(a), Commit::Cancelled);
    assert!(!commit_written(a));
    assert!(!state.is_take_cancelled(older));
    assert!(is_alive(older));
    drop(ticket);
    let next = b.publish(app).unwrap().expect("A must not cancel B").0;
    commands::cancel_dictation_take(app.clone(), a)
        .await
        .unwrap();
    assert!(!state.is_take_cancelled(next));
    assert_eq!(state.get_current_state(), RecordingState::Starting);
    assert!(is_alive(older) && !state.is_take_cancelled(older));
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn an_older_takes_cancellation_is_never_a_newer_takes() {
    let _lifecycle = lifecycle();
    let app = app(MAX_LIMIT);
    let state = app.state::<AppState>();
    let (older, _older_ticket) = stopped_take(&app);
    let newer = begin_recording_generation();
    state.begin_take_cancellation(newer);
    claim(
        &state,
        newer,
        state.cancellation_for(newer),
        crate::recording::start_source::StartSource::Cli,
    );
    assert!(!desktop_dictation(newer));
    // The newer take on the mic is cancelled: the older take still lands.
    state.request_cancellation();
    assert!(state.is_take_cancelled(newer));
    assert!(!state.is_take_cancelled(older));
    assert!(!crate::recording::take::abandoned(older));
    // The older take is cancelled from its row: the newer take is untouched.
    let fresh = begin_recording_generation();
    state.begin_take_cancellation(fresh);
    claim(
        &state,
        fresh,
        state.cancellation_for(fresh),
        crate::recording::start_source::StartSource::Hotkey,
    );
    assert!(desktop_dictation(fresh));
    assert!(cancel(app.handle(), older));
    assert!(state.is_take_cancelled(older));
    assert!(!state.is_take_cancelled(fresh));
}

#[test]
fn the_newest_take_keeps_todays_delivery_wherever_focus_is() {
    let started = Focus::new(7, "1");
    let elsewhere = Focus::new(8, "2");
    assert_eq!(
        verdict(true, Some(&started), Some(&elsewhere), |_| false),
        Verdict::Paste
    );
    assert_eq!(verdict(true, None, None, |_| false), Verdict::Paste);
}

#[test]
fn an_older_take_pastes_only_into_the_window_it_started_in() {
    let started = Focus::new(7, "1");
    // Same app and window in front: paste as today.
    assert_eq!(
        verdict(false, Some(&started), Some(&Focus::new(7, "1")), |_| true),
        Verdict::Paste
    );
    // Its window was closed.
    assert_eq!(
        verdict(false, Some(&started), Some(&Focus::new(8, "2")), |_| false),
        Verdict::Hold(HeldReason::WindowClosed)
    );
    // Its window exists but another window of the same app is in front.
    assert_eq!(
        verdict(false, Some(&started), Some(&Focus::new(7, "3")), |_| true),
        Verdict::Hold(HeldReason::NotInFront)
    );
    // Nothing known about where it started: never pasted on a guess.
    assert_eq!(
        verdict(false, None, Some(&Focus::new(7, "1")), |_| true),
        Verdict::Hold(HeldReason::NotInFront)
    );
}

#[test]
fn a_held_take_keeps_its_text_until_it_is_pasted_or_closed() {
    held().insert(
        u64::MAX - 3,
        HeldText {
            text: "first".into(),
            app_name: "Notes".into(),
            icon_key: None,
            recovery: recovery::Route::Card,
        },
    );
    held().insert(
        u64::MAX - 2,
        HeldText {
            text: "second".into(),
            app_name: "Mail".into(),
            icon_key: None,
            recovery: recovery::Route::Card,
        },
    );
    assert_eq!(
        held_app(u64::MAX - 3).map(|(name, _)| name),
        Some("Notes".into())
    );
    // Two cards never fight over one clipboard: each keeps its own text.
    assert_eq!(take_held(u64::MAX - 2).as_deref(), Some("second"));
    assert_eq!(take_held(u64::MAX - 3).as_deref(), Some("first"));
    assert_eq!(take_held(u64::MAX - 3), None);
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_newer_take_that_begins_never_retires_an_older_take_still_finishing() {
    let _lifecycle = lifecycle();
    let app = app(MAX_LIMIT);
    let (older, _ticket) = stopped_take(&app);
    let state = app.state::<AppState>();
    let token = state.cancellation_for(older);
    let newer = begin_recording_generation();
    assert!(is_alive(older));
    assert!(!crate::recording::take::abandoned(older));
    assert!(!token.is_cancelled());
    // A take that never reached a stop is retired by the next take, as before.
    begin_recording_generation();
    assert!(crate::recording::take::abandoned(newer));
}

#[test]
fn an_older_take_that_landed_keeps_its_last_events_and_a_cancelled_one_does_not() {
    let mut queue = Queue::default();
    queue.takes.insert(1, record(Phase::Delivering, 9));
    queue.takes.insert(2, record(Phase::Waiting, 9));
    queue.settle(1, false);
    assert!(
        queue.landed.contains(&1),
        "its paste result must still reach the pill"
    );
    assert!(queue.cancel(9, 2).is_some());
    queue.settle(2, false);
    assert!(
        !queue.landed.contains(&2),
        "a cancelled take shows nothing more"
    );
}

// MOI-1309: what breaks above limit 1, each at limit 5.

/// Review #6: the × the user saw still cancels a take that began delivering.
#[test]
fn a_take_that_began_delivering_can_still_be_cancelled() {
    let mut queue = Queue::default();
    queue.takes.insert(1, record(Phase::Delivering, 9));
    assert!(
        queue.cancel(9, 1).is_some(),
        "the × still works until the paste itself"
    );
}

#[test]
fn update_waits_for_older_delivery_even_when_the_newest_take_left_the_mic_idle() {
    let _lifecycle = lifecycle();
    let app = app(MAX_LIMIT);
    let state = app.state::<AppState>();
    let (older, ticket) = stopped_take(&app);
    begin_recording_generation();
    assert_eq!(state.get_current_state(), RecordingState::Idle);
    assert!(!idle_for_update(&state));
    for phase in [
        Phase::Transcribing,
        Phase::Polishing,
        Phase::Ready,
        Phase::Delivering,
    ] {
        assert!(queue().set_phase(older, phase));
        assert!(!idle_for_update(&state));
    }
    drop(ticket);
    assert_eq!(queue().unfinished(state.take_owner), 0);
}

/// Review #18: a kept retry never lands ahead of an older take still finishing.
#[test]
fn a_kept_retry_waits_while_an_older_take_still_finishes() {
    let _lifecycle = lifecycle();
    let app = app(MAX_LIMIT);
    let state = app.state::<AppState>();
    let (_older, _ticket) = stopped_take(&app);
    // The newest take began and was cancelled: the app is idle again.
    begin_recording_generation();
    assert_eq!(
        state.pending_start.admit_retry(&state, || Ok(())),
        Err("Dictation is busy".to_string())
    );
}

/// Design note (a): a take waiting behind an older one has its audio in the
/// kept index, so a quit or crash leaves it recoverable; a cancel removes it.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_waiting_takes_audio_is_in_the_kept_index_until_it_is_cancelled() {
    let _lifecycle = lifecycle();
    // Other tests' waiting takes index into the shared folder at the same time.
    let root = tempfile::tempdir().unwrap();
    let app = app_in(MAX_LIMIT, root.path());
    let data = app.path().app_data_dir().unwrap();
    let (_older, _older_ticket) = stopped_take(&app);
    let (newer, _ticket) = stopped_take(&app);
    let capture = uuid::Uuid::new_v4().to_string();
    // A local engine's take waits on its normalized copy, not recording.wav.
    let audio = data
        .join("captures")
        .join(&capture)
        .join("normalized_1.wav");
    std::fs::create_dir_all(audio.parent().unwrap()).unwrap();
    std::fs::write(&audio, [0u8; 44]).unwrap();
    set_audio(newer, audio.clone());
    let kept = data.join("failed-recordings");
    let entries = || -> std::collections::BTreeSet<std::path::PathBuf> {
        std::fs::read_dir(&kept)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect()
    };
    let before = entries();
    let is_index = |p: &std::path::PathBuf| p.extension().is_some_and(|e| e == "json");
    let handle = app.handle().clone();
    let waiting = tokio::spawn(async move { wait_to_transcribe(&handle, newer).await });
    let index = settles_within(async {
        loop {
            if let Some(index) = entries().difference(&before).find(|p| is_index(p)) {
                return index.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("its audio is in the kept index while it waits");
    assert!(
        index.with_extension("wav").exists(),
        "with its own link to the audio"
    );
    let entry = std::fs::read_to_string(&index).unwrap();
    assert!(
        !entry.contains(&capture) && !entry.contains("captures"),
        "never a path"
    );
    assert!(audio.exists(), "the take still reads its own file");
    let held = settles_within(async {
        while with_record(newer, |r| r.waiting.is_none()).unwrap_or(true) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(held.is_some(), "the take holds its entry while it waits");
    assert!(cancel(app.handle(), newer));
    assert!(!index.exists(), "a cancelled take is never recovered");
    assert!(!index.with_extension("wav").exists());
    assert_eq!(
        settles_within(waiting).await.map(Result::unwrap),
        Some(false)
    );
}

/// Review #6: past the paste itself it is too late; before it, a cancel wins.
#[test]
fn a_cancel_before_the_paste_commits_wins_and_after_it_is_refused() {
    let mut queue = Queue::default();
    queue.takes.insert(1, record(Phase::Delivering, 9));
    assert!(queue.cancel(9, 1).is_some());
    assert_eq!(
        queue.commit(1, false, Verdict::Paste, 2),
        Commit::Cancelled,
        "nothing is pasted"
    );
    queue.takes.insert(2, record(Phase::Delivering, 9));
    assert_eq!(queue.commit(2, false, Verdict::Paste, 2), Commit::Paste);
    assert!(queue.cancel(9, 2).is_none(), "the paste is being posted");
}

#[test]
fn only_a_current_unqueued_take_may_commit_without_a_record() {
    let mut queue = Queue::default();
    assert_eq!(queue.commit(2, true, Verdict::Paste, 2), Commit::Paste);
    for judged_newest in [true, false] {
        assert_eq!(
            queue.commit(1, judged_newest, Verdict::Paste, 2),
            Commit::Cancelled
        );
    }
}

/// Review #2: the window is judged at the paste itself, and again when a newer
/// take began after the take was judged the newest.
#[test]
fn the_paste_boundary_judges_the_window_again_when_a_newer_take_began() {
    let mut queue = Queue::default();
    queue.takes.insert(1, record(Phase::Delivering, 9));
    assert_eq!(
        queue.commit(1, true, Verdict::Paste, 2),
        Commit::Rejudge,
        "a newer generation is out before its record exists"
    );
    // A newer take's record, before its start claimed it.
    queue.takes.insert(2, record(Phase::Recording, 0));
    assert_eq!(
        queue.commit(1, true, Verdict::Paste, 1),
        Commit::Rejudge,
        "a take began after it was judged the newest"
    );
    assert_eq!(
        queue.commit(1, false, Verdict::Hold(HeldReason::NotInFront), 2),
        Commit::Hold(HeldReason::NotInFront),
        "its window is no longer in front: held, not pasted"
    );
    assert!(
        queue.cancel(9, 1).is_some(),
        "a held take committed nothing"
    );
    queue.takes.insert(3, record(Phase::Delivering, 9));
    assert_eq!(
        queue.commit(3, true, Verdict::Paste, 3),
        Commit::Paste,
        "the newest take pastes as it always did"
    );
}

/// Review #9: after the newest take is cancelled, an older take still finishing
/// keeps Esc and the pill. A lone take never counts, so limit 1 is unchanged.
#[test]
fn an_older_take_still_finishing_keeps_esc_and_the_pill_after_the_newest_is_cancelled() {
    let mut queue = Queue::default();
    queue.takes.insert(1, record(Phase::Transcribing, 9));
    assert!(!queue.older_unfinished(9, 1), "a lone take is today's take");
    queue.takes.insert(2, record(Phase::Recording, 9));
    assert!(queue.older_unfinished(9, 2));
    assert!(
        !queue.older_unfinished(8, 2),
        "never another app state's take"
    );
}

/// Review #12: a take that ends at its stop reports after the older takes, as
/// its result would, and keeps its place until then.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_take_that_ends_at_its_stop_reports_after_the_older_takes() {
    let _lifecycle = lifecycle();
    let app = app(MAX_LIMIT);
    let (_older, older_ticket) = stopped_take(&app);
    let (newer, newer_ticket) = stopped_take(&app);
    let (reported, mut on_report) = tokio::sync::oneshot::channel();
    report_in_order(app.handle(), newer, Some(newer_ticket), async move {
        let _ = reported.send(());
    })
    .await;
    assert!(
        on_report.try_recv().is_err(),
        "its card waits while the older take finishes"
    );
    assert!(is_alive(newer), "and it keeps its place");
    drop(older_ticket);
    assert!(
        settles_within(&mut on_report).await.is_some(),
        "then it reports"
    );
    assert!(settles_within(async {
        while is_alive(newer) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .is_some());
}

/// Review #10: every take that ends at its stop (too short, no engine, audio
/// that would not decode, a kept card) settles through one ordered helper: its
/// report waits for the older takes, and its audio outlives the stop until
/// then, in the kept index so a quit or a crash leaves it recoverable.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_take_that_ends_at_its_stop_keeps_its_audio_until_it_reports_in_order() {
    let _lifecycle = lifecycle();
    let app = app(MAX_LIMIT);
    let data = app.path().app_data_dir().unwrap();
    let files = crate::recording::storage::CaptureFiles::create(&data).unwrap();
    let audio = files.audio_path();
    std::fs::write(&audio, b"take").unwrap();
    files.writer_stopped(false);
    let (_older, older_ticket) = stopped_take(&app);
    let (newer, newer_ticket) = stopped_take(&app);
    let (reported, mut on_report) = tokio::sync::oneshot::channel();
    settle_in_order(
        app.handle(),
        newer,
        Some(newer_ticket),
        &audio,
        |_, path| async move {
            let _ = reported.send(path.exists());
        },
    )
    .await;
    drop(files);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        on_report.try_recv().is_err(),
        "its card waits while the older take finishes"
    );
    assert!(audio.exists(), "the stop's own cleanup leaves its audio");
    let indexed = settles_within(async {
        while with_record(newer, |r| r.waiting.is_none()).unwrap_or(true) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        indexed.is_some(),
        "its audio is in the kept index while it waits"
    );
    drop(older_ticket);
    assert_eq!(
        settles_within(&mut on_report).await.map(Result::ok),
        Some(Some(true)),
        "then it reports with its audio still there"
    );
}

/// Design note (a): at ten minutes of audio waiting to be transcribed, a new
/// start is refused with "Wait for one to finish"; a take on the mic is not cut.
#[test]
fn a_start_is_refused_once_ten_minutes_of_audio_wait() {
    let take = |audio_ms| Record {
        audio_ms,
        ..record(Phase::Waiting, 9)
    };
    let mut queue = Queue::default();
    queue.takes.insert(1, take(6 * 60_000));
    queue.takes.insert(2, take(3 * 60_000));
    assert_eq!(admission_at(&queue, 9, MAX_LIMIT), Admission::Open);
    queue.takes.insert(3, take(60_000));
    assert_eq!(admission_at(&queue, 9, MAX_LIMIT), Admission::Full(3));
    assert_eq!(
        refusal(MAX_LIMIT, 3),
        crate::outcome::Ignored::QueueFull { unfinished: 3 }
    );
    assert!(queue.set_phase(1, Phase::Ready));
    assert_eq!(
        admission_at(&queue, 9, MAX_LIMIT),
        Admission::Open,
        "transcribed audio no longer waits"
    );
}
