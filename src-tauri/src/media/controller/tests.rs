#[cfg(target_os = "macos")]
use super::darwin::{PAUSE_MECHANISM_COMMAND, PAUSE_MECHANISM_MUTE, PAUSE_MECHANISM_NONE};
use super::*;

#[test]
fn test_controller_creation() {
    let controller = MediaPauseController::new();
    assert!(!controller
        .was_playing_before_recording
        .load(Ordering::SeqCst));
}

#[cfg(target_os = "macos")]
#[test]
fn test_new_controller_has_no_pause_mechanism() {
    let controller = MediaPauseController::new();
    assert_eq!(
        controller.pause_mechanism.load(Ordering::SeqCst),
        PAUSE_MECHANISM_NONE
    );
    assert!(!controller.was_muted_before_recording.load(Ordering::SeqCst));
}

#[cfg(target_os = "macos")]
#[test]
fn test_resume_without_mechanism_is_noop() {
    let controller = MediaPauseController::new();
    controller
        .was_playing_before_recording
        .store(true, Ordering::SeqCst);
    // mechanism == NONE: resume must not touch any OS API and report false.
    assert!(!controller.resume_macos());
    assert_eq!(
        controller.pause_mechanism.load(Ordering::SeqCst),
        PAUSE_MECHANISM_NONE
    );
}

#[cfg(target_os = "macos")]
#[test]
fn test_resume_mute_preserves_user_muted_device() {
    // User muted the device themselves before recording: resume must keep
    // it muted and report success without touching CoreAudio.
    let controller = MediaPauseController::new();
    controller
        .was_playing_before_recording
        .store(true, Ordering::SeqCst);
    controller
        .pause_mechanism
        .store(PAUSE_MECHANISM_MUTE, Ordering::SeqCst);
    controller
        .was_muted_before_recording
        .store(true, Ordering::SeqCst);
    assert!(controller.resume_macos());
    // mechanism consumed
    assert_eq!(
        controller.pause_mechanism.load(Ordering::SeqCst),
        PAUSE_MECHANISM_NONE
    );
}

#[cfg(target_os = "macos")]
#[test]
fn test_reset_clears_mechanism() {
    let controller = MediaPauseController::new();
    controller
        .pause_mechanism
        .store(PAUSE_MECHANISM_COMMAND, Ordering::SeqCst);
    controller
        .was_muted_before_recording
        .store(true, Ordering::SeqCst);
    controller.reset();
    assert_eq!(
        controller.pause_mechanism.load(Ordering::SeqCst),
        PAUSE_MECHANISM_NONE
    );
    assert!(!controller.was_muted_before_recording.load(Ordering::SeqCst));
}

#[test]
fn test_default_impl() {
    let controller = MediaPauseController::default();
    assert!(!controller
        .was_playing_before_recording
        .load(Ordering::SeqCst));
}

#[test]
fn test_resume_without_pause_does_nothing() {
    let controller = MediaPauseController::new();
    // Should return false since we didn't pause anything
    assert!(!controller.resume_if_we_paused());
}

#[test]
fn test_resume_clears_was_playing_flag() {
    let controller = MediaPauseController::new();
    // Manually set the flag to true
    controller
        .was_playing_before_recording
        .store(true, Ordering::SeqCst);

    // Resume should clear the flag (swap returns old value)
    // Note: actual resume behavior depends on platform APIs
    let _ = controller.resume_if_we_paused();

    // Flag should be cleared after resume attempt
    assert!(!controller
        .was_playing_before_recording
        .load(Ordering::SeqCst));
}

#[test]
fn test_reset() {
    let controller = MediaPauseController::new();
    controller
        .was_playing_before_recording
        .store(true, Ordering::SeqCst);
    controller.reset();
    assert!(!controller
        .was_playing_before_recording
        .load(Ordering::SeqCst));
}

#[test]
fn test_multiple_resets_are_safe() {
    let controller = MediaPauseController::new();
    controller.reset();
    controller.reset();
    controller.reset();
    assert!(!controller
        .was_playing_before_recording
        .load(Ordering::SeqCst));
}

#[test]
fn test_was_playing_flag_is_atomic() {
    use std::sync::Arc;
    use std::thread;

    let controller = Arc::new(MediaPauseController::new());
    let mut handles = vec![];

    // Spawn multiple threads toggling the flag
    for i in 0..10 {
        let c = Arc::clone(&controller);
        handles.push(thread::spawn(move || {
            c.was_playing_before_recording
                .store(i % 2 == 0, Ordering::SeqCst);
            c.was_playing_before_recording.load(Ordering::SeqCst)
        }));
    }

    // All threads should complete without panic
    for handle in handles {
        let _ = handle.join().unwrap();
    }
}

#[test]
fn test_parking_lot_mutex_survives_panic() {
    use parking_lot::Mutex;
    use std::sync::Arc;
    use std::thread;

    let mutex = Arc::new(Mutex::new(Some(String::from("test-value"))));
    let mutex_clone = Arc::clone(&mutex);

    // Spawn a thread that modifies the value, then panics while holding the lock.
    // If the mutex poisoned, the write would be lost and lock() would fail.
    let handle = thread::spawn(move || {
        let mut guard = mutex_clone.lock();
        *guard = Some(String::from("modified-before-panic"));
        panic!("intentional test panic");
    });

    // The thread should have panicked
    let result = handle.join();
    assert!(result.is_err(), "Thread should have panicked");

    // parking_lot::Mutex should NOT be poisoned — we can still lock it,
    // and the write from the panicking thread should be visible.
    let value = mutex.lock().clone();
    assert_eq!(value, Some(String::from("modified-before-panic")));
}

#[test]
fn epoch_guard_prevents_stale_async_resume_from_undoing_newer_pause() {
    let controller = MediaPauseController::new();
    assert!(!controller.has_pending_or_active_pause());

    // Take 1 paused media at epoch 0.
    let take1_epoch = controller.epoch();
    controller
        .was_playing_before_recording
        .store(true, Ordering::SeqCst);
    assert!(controller.has_pending_or_active_pause());

    // Take 2 begins before Take 1's offloaded resume runs: epoch advances.
    controller.epoch.fetch_add(1, Ordering::SeqCst);

    // Take 1's stale async resume must bail out without clearing Take 2's state.
    assert!(!controller.resume_if_we_paused_at(take1_epoch));
    assert!(controller
        .was_playing_before_recording
        .load(Ordering::SeqCst));

    // A matching epoch (Take 2's own stop) consumes the flag normally.
    let take2_epoch = controller.epoch();
    let _ = controller.resume_if_we_paused_at(take2_epoch);
    assert!(!controller
        .was_playing_before_recording
        .load(Ordering::SeqCst));
}

#[test]
fn windows_back_to_back_pause_carries_forward_owned_session() {
    // Only carry forward when both the owned-pause flag and session id exist.
    assert!(MediaPauseController::should_carry_forward_owned_pause(
        true, true
    ));
    assert!(!MediaPauseController::should_carry_forward_owned_pause(
        true, false
    ));
    assert!(!MediaPauseController::should_carry_forward_owned_pause(
        false, true
    ));
    assert!(!MediaPauseController::should_carry_forward_owned_pause(
        false, false
    ));

    #[cfg(target_os = "windows")]
    {
        let controller = MediaPauseController::new();
        controller
            .was_playing_before_recording
            .store(true, Ordering::SeqCst);
        *controller.paused_session_source_app_user_model_id.lock() =
            Some("SpotifyAB.SpotifyMusic".to_string());
        assert!(controller.pause_if_playing());
        assert!(controller
            .was_playing_before_recording
            .load(Ordering::SeqCst));
        assert_eq!(
            controller
                .paused_session_source_app_user_model_id
                .lock()
                .as_deref(),
            Some("SpotifyAB.SpotifyMusic")
        );
    }
}
