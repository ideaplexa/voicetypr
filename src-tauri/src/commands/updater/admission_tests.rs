use super::{idle_for_update, Action, Reservation};
use crate::commands::audio::StopInFlightGuard;
use crate::recording::{
    deferred_start::as_deferred, secure_input::StartPermit, start_source::StartSource,
};
use crate::{AppState, RecordingState};
use std::sync::{mpsc, Barrier};

fn reserve(state: &AppState, action: Action) -> Result<Option<Reservation>, String> {
    state
        .update_handoff
        .reserve(action, || idle_for_update(state))
}

fn when_idle(state: &AppState, action: Action) -> Reservation {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        if let Some(reservation) = reserve(state, action).unwrap() {
            return reservation;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
}

fn start(state: &AppState) -> Option<crate::recording::pending_start::StartRequest<'_>> {
    state.pending_start.claim(
        state,
        StartSource::Hotkey,
        StartPermit::capture_state(state),
    )
}

#[test]
fn start_first_defers_install_even_before_the_mic_opens() {
    let state = AppState::new();
    let claimed = Barrier::new(2);
    let (release, wait) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            claimed.wait();
            let deferred = reserve(&state, Action::Install).unwrap().is_none();
            release.send(deferred).unwrap();
        });
        let request = start(&state);
        claimed.wait();
        assert!(request.is_some());
        assert!(wait.recv().unwrap());
        drop(request);
    });
    for phase in [
        RecordingState::Starting,
        RecordingState::Recording,
        RecordingState::Stopping,
        RecordingState::Transcribing,
    ] {
        state.transition_recording_state(phase).unwrap();
        assert!(reserve(&state, Action::Install).unwrap().is_none());
    }
    let stop = StopInFlightGuard::try_acquire(state.stop_in_flight.clone(), 9).unwrap();
    state
        .transition_recording_state(RecordingState::Idle)
        .unwrap();
    assert!(reserve(&state, Action::Install).unwrap().is_none());
    drop(stop);
    let restore = super::UpdateBlocker::begin();
    assert!(reserve(&state, Action::Install).unwrap().is_none());
    drop(restore);
    when_idle(&state, Action::Install)
        .install(|| Ok(()))
        .unwrap();
}

#[test]
fn apply_first_excludes_new_deferred_and_retry_starts_until_failure_then_allows_a_take() {
    let state = AppState::new();
    let waiting = state.pending_start.deferred();
    let id = waiting.defer();
    let installing = when_idle(&state, Action::Install);
    let applying = Barrier::new(2);
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            applying.wait();
            assert!(start(&state).is_none());
            assert!(waiting.claim(id));
            assert!(as_deferred(id, || start(&state)).is_none());
            assert!(state.pending_start.admit_retry(&state, || Ok(())).is_err());
            assert!(reserve(&state, Action::Install).is_err());
        });
        let result = installing.install(|| {
            applying.wait();
            worker.join().unwrap();
            Err("failed".into())
        });
        assert!(result.is_err());
    });
    assert!(start(&state).is_some());
    when_idle(&state, Action::Install)
        .install(|| Ok(()))
        .unwrap();
    assert!(reserve(&state, Action::Install).is_err());
    let request = start(&state).unwrap();
    assert!(reserve(&state, Action::Restart).unwrap().is_none());
    drop(request);
    let mut restarts = 0;
    when_idle(&state, Action::Restart)
        .restart(|| {
            assert!(start(&state).is_none());
            restarts += 1;
        })
        .unwrap();
    assert_eq!(restarts, 1);
    assert!(reserve(&state, Action::Restart).is_err());
    assert!(start(&state).is_none());
}

#[test]
fn quit_wins_over_a_staged_install_and_its_late_release() {
    let state = AppState::new();
    let installing = when_idle(&state, Action::Install);
    state.close_dictation_for_exit();
    assert!(installing
        .install(|| panic!("installer ran during quit"))
        .is_err());
    assert!(start(&state).is_none());
    assert!(reserve(&state, Action::Install).is_err());
}

#[test]
fn uncertain_publication_never_counts_as_idle() {
    let state = AppState::new();
    state.pending_start.serialized(|| {
        assert!(reserve(&state, Action::Install).unwrap().is_none());
    });
    assert!(start(&state).is_some());
}

#[test]
fn a_detached_delivery_hands_off_to_restore_without_an_update_gap() {
    let state = AppState::new();
    for action in [Action::Install, Action::Restart] {
        let delivery = state.update_handoff.admit_work().unwrap();
        let (ready, posted) = mpsc::channel();
        let (release, waiting) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            ready.send(()).unwrap();
            waiting.recv().unwrap();
            let restore = super::UpdateBlocker::begin();
            drop(delivery);
            restore
        });
        posted.recv().unwrap();
        assert!(reserve(&state, action).unwrap().is_none());
        release.send(()).unwrap();
        let restore = worker.join().unwrap();
        assert!(reserve(&state, action).unwrap().is_none());
        drop(restore);
        let reservation = when_idle(&state, action);
        assert!(state.update_handoff.admit_work().is_err());
        match action {
            Action::Install => reservation.install(|| Ok(())).unwrap(),
            Action::Restart => reservation.restart(|| ()).unwrap(),
        }
    }
}

#[test]
fn quit_drains_an_admitted_paste_through_its_timer_but_not_other_work() {
    use super::UpdateBlocker;
    use std::time::{Duration, Instant};

    let state = AppState::new();
    let _unrelated = state.update_handoff.admit_work().unwrap();
    let paste = state.update_handoff.admit_clipboard().unwrap();
    state.close_dictation_for_exit();
    assert!(state.update_handoff.admit_clipboard().is_err());
    assert!(!UpdateBlocker::drain_clipboard_until(Instant::now()));
    let timer = UpdateBlocker::begin_clipboard();
    drop(paste);
    assert!(!UpdateBlocker::drain_clipboard_until(Instant::now()));
    drop(timer);
    assert!(UpdateBlocker::drain_clipboard_until(
        Instant::now() + Duration::from_secs(2)
    ));
}
