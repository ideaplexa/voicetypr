use std::sync::atomic::Ordering;

use super::{now_playing::now_playing_snapshot_via_osascript, MediaPauseController};

// ============================================
// macOS implementation: layered pause with verification.
//
// Layer 1 — MediaRemote `pause` command via the `media-remote` crate.
//   Works for native players that accept remote commands (Music, Spotify…).
// Layer 2 — NX_KEYTYPE_PLAY system-defined HID event (what the F8 media key
//   produces). Reaches players that ignore MediaRemote but obey the key
//   (e.g. Plexamp).
// Layer 3 — Mute the default output device via CoreAudio. The only layer a
//   browser-based player cannot ignore; this is the documented fallback for
//   browsers (verified live: a Chromium-embedded player accepted layers 1–2
//   with "success" while still playing).
// Every layer is verified through now-playing state before being trusted,
// and resume inverts exactly the mechanism that worked.
#[cfg(target_os = "macos")]
pub(super) const PAUSE_MECHANISM_NONE: u8 = 0;
#[cfg(target_os = "macos")]
pub(super) const PAUSE_MECHANISM_COMMAND: u8 = 1;
#[cfg(target_os = "macos")]
pub(super) const PAUSE_MECHANISM_KEY: u8 = 2;
#[cfg(target_os = "macos")]
pub(super) const PAUSE_MECHANISM_MUTE: u8 = 3;

#[cfg(target_os = "macos")]
enum PauseOutcome {
    NotPlaying,
    Command,
    Key,
    Mute {
        was_muted_before: bool,
        device_id: u32,
    },
    Failed,
}

#[cfg(target_os = "macos")]
pub(super) struct PendingPause {
    handle: std::thread::JoinHandle<PauseOutcome>,
}

#[cfg(target_os = "macos")]
impl MediaPauseController {
    /// Application-exit cleanup: resolve any in-flight pause and restore a
    /// device we muted. Player pause state is left alone (the player owns
    /// it); the system output mute is ours to restore.
    pub fn cleanup_on_exit(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        let mut guard = self.pending_pause.lock();
        self.join_pending_pause_locked(&mut guard);
        let mechanism = self
            .pause_mechanism
            .swap(PAUSE_MECHANISM_NONE, Ordering::SeqCst);
        let device = self.muted_output_device.swap(0, Ordering::SeqCst);
        let was_user_muted = self
            .was_muted_before_recording
            .swap(false, Ordering::SeqCst);
        self.was_playing_before_recording
            .store(false, Ordering::SeqCst);
        drop(guard);
        if mechanism == PAUSE_MECHANISM_MUTE && !was_user_muted && device != 0 {
            if let Err(err) = set_output_device_muted(device, false) {
                log::warn!("⚠️ Exit unmute failed for device {}: {}", device, err);
            }
        }
    }
}

#[cfg(target_os = "macos")]
impl MediaPauseController {
    /// Kick off the layered pause off the recording-start critical path.
    /// The layered logic can cost ~300ms (state check + verification polls);
    /// running it on a worker keeps `Starting` latency untouched. The stop
    /// and cancel paths join the pending pause before resuming.
    ///
    /// All lifecycle mutations (spawn publication, join, resume, exit
    /// cleanup) hold `pending_pause` for their whole critical section so
    /// they are mutually exclusive — an exit can never race a stop-path
    /// join into dropping a completed mute.
    pub(super) fn pause_if_playing_macos(&self) -> bool {
        let mut guard = self.pending_pause.lock();
        self.join_pending_pause_locked(&mut guard);
        // Still holding a pause from the previous recording (user re-recorded
        // before resume): keep it — re-running the layers would either pause
        // a second time or flip the was-muted flag on our own mute.
        if self.pause_mechanism.load(Ordering::SeqCst) != PAUSE_MECHANISM_NONE {
            log::debug!("Media already paused by previous recording; keeping it paused");
            return true;
        }
        let handle = std::thread::spawn(perform_layered_pause);
        *guard = Some(PendingPause { handle });
        true
    }

    #[cfg(test)]
    pub(super) fn resume_macos(&self) -> bool {
        let mut guard = self.pending_pause.lock();
        self.join_pending_pause_locked(&mut guard);
        self.resume_macos_locked(None)
    }

    pub(super) fn resume_macos_locked(&self, expected_epoch: Option<u64>) -> bool {
        let mechanism = self
            .pause_mechanism
            .swap(PAUSE_MECHANISM_NONE, Ordering::SeqCst);
        match mechanism {
            PAUSE_MECHANISM_COMMAND => {
                if now_playing_snapshot_via_osascript()
                    .and_then(|s| s.is_playing)
                    .unwrap_or(false)
                {
                    log::debug!("Media already playing, skipping resume");
                    return false;
                }
                if self.epoch_superseded(expected_epoch) {
                    // A newer recording started while osascript was running;
                    // keep the paused state for it instead of resuming.
                    self.set_pause_state(PAUSE_MECHANISM_COMMAND, false, 0);
                    return false;
                }
                log::info!("🎵 Resuming media via MediaRemote play...");
                media_remote::send_command(media_remote::Command::Play)
            }
            PAUSE_MECHANISM_KEY => {
                // The media key is a TOGGLE: only post it when now-playing
                // is specifically Some(false). An unknown state must skip —
                // toggling already-playing media would pause it.
                match now_playing_snapshot_via_osascript().and_then(|s| s.is_playing) {
                    Some(false) => {
                        if self.epoch_superseded(expected_epoch) {
                            self.set_pause_state(PAUSE_MECHANISM_KEY, false, 0);
                            return false;
                        }
                        log::info!("🎵 Resuming media via media key event...");
                        post_media_play_pause_key();
                        true
                    }
                    Some(true) => {
                        log::debug!("Media already playing, skipping key resume");
                        false
                    }
                    None => {
                        log::debug!("Now-playing state unknown; skipping key resume");
                        false
                    }
                }
            }
            PAUSE_MECHANISM_MUTE => {
                if self.was_muted_before_recording.load(Ordering::SeqCst) {
                    log::debug!("Output was muted before recording; leaving muted");
                    self.was_muted_before_recording
                        .store(false, Ordering::SeqCst);
                    return true;
                }
                let device = self.muted_output_device.swap(0, Ordering::SeqCst);
                if self.epoch_superseded(expected_epoch) {
                    self.set_pause_state(PAUSE_MECHANISM_MUTE, false, device);
                    return false;
                }
                log::info!("🎵 Unmuting output device {}...", device);
                match set_output_device_muted(device, false) {
                    Ok(()) => {
                        self.was_muted_before_recording
                            .store(false, Ordering::SeqCst);
                        true
                    }
                    Err(err) => {
                        // Keep the mute state published so a later stop or
                        // cancel path retries the unmute instead of
                        // stranding a muted output device.
                        log::warn!("⚠️ Failed to unmute output (will retry): {}", err);
                        self.set_pause_state(PAUSE_MECHANISM_MUTE, false, device);
                        false
                    }
                }
            }
            _ => false,
        }
    }

    /// Join and apply a pending pause while the lifecycle lock is held.
    pub(super) fn join_pending_pause_locked(
        &self,
        guard: &mut parking_lot::MutexGuard<'_, Option<PendingPause>>,
    ) {
        if let Some(pending) = guard.take() {
            match pending.handle.join() {
                Ok(outcome) => self.apply_outcome(outcome),
                Err(_) => log::warn!("⚠️ Media pause worker panicked"),
            }
        }
    }

    fn apply_outcome(&self, outcome: PauseOutcome) {
        match outcome {
            PauseOutcome::NotPlaying => {
                log::debug!("No media playing, nothing to pause");
                self.clear_pause_state();
            }
            PauseOutcome::Command => {
                log::info!("✅ Media paused via MediaRemote command");
                self.set_pause_state(PAUSE_MECHANISM_COMMAND, false, 0);
            }
            PauseOutcome::Key => {
                log::info!("✅ Media paused via media key event");
                self.set_pause_state(PAUSE_MECHANISM_KEY, false, 0);
            }
            PauseOutcome::Mute {
                was_muted_before,
                device_id,
            } => {
                log::info!("✅ Media muted via CoreAudio (player ignored pause commands)");
                self.set_pause_state(PAUSE_MECHANISM_MUTE, was_muted_before, device_id);
            }
            PauseOutcome::Failed => {
                log::warn!("⚠️ All media pause layers failed");
                self.clear_pause_state();
            }
        }
    }

    /// Publish pause state. Ordering matters: the mechanism and mute
    /// provenance become visible BEFORE the `was_playing` ready flag, so a
    /// racing resume that observes the flag also observes a complete state.
    fn set_pause_state(&self, mechanism: u8, was_muted_before: bool, device_id: u32) {
        self.pause_mechanism.store(mechanism, Ordering::SeqCst);
        self.was_muted_before_recording
            .store(was_muted_before, Ordering::SeqCst);
        self.muted_output_device.store(device_id, Ordering::SeqCst);
        self.was_playing_before_recording
            .store(true, Ordering::SeqCst);
    }

    fn clear_pause_state(&self) {
        self.was_playing_before_recording
            .store(false, Ordering::SeqCst);
        self.pause_mechanism
            .store(PAUSE_MECHANISM_NONE, Ordering::SeqCst);
        self.was_muted_before_recording
            .store(false, Ordering::SeqCst);
        self.muted_output_device.store(0, Ordering::SeqCst);
    }
}

/// The layered pause, as a free function so it can run on a worker thread
/// without borrowing the controller.
#[cfg(target_os = "macos")]
fn perform_layered_pause() -> PauseOutcome {
    let is_playing = now_playing_snapshot_via_osascript()
        .and_then(|s| s.is_playing)
        .unwrap_or(false);
    if !is_playing {
        return PauseOutcome::NotPlaying;
    }

    log::info!("🎵 Media is playing, pausing for recording...");

    // Layer 1: MediaRemote pause command.
    if media_remote::send_command(media_remote::Command::Pause) && wait_until_paused(250) {
        return PauseOutcome::Command;
    }

    // Layer 2: hardware media-key event.
    post_media_play_pause_key();
    if wait_until_paused(250) {
        return PauseOutcome::Key;
    }
    // Layer 3: mute the default output device.
    match mute_default_output() {
        Ok((was_muted_before, device_id)) => PauseOutcome::Mute {
            was_muted_before,
            device_id,
        },
        Err(err) => {
            log::warn!("⚠️ Mute fallback failed: {}", err);
            PauseOutcome::Failed
        }
    }
}

/// Poll now-playing state until it reports paused, or `timeout_ms` elapses.
#[cfg(target_os = "macos")]
fn wait_until_paused(timeout_ms: u64) -> bool {
    let mut waited = 0u64;
    while waited <= timeout_ms {
        match now_playing_snapshot_via_osascript() {
            Some(snapshot) => match snapshot.is_playing {
                Some(false) => return true,
                Some(true) => {}
                None => return false,
            },
            None => return false,
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        waited += 50;
    }
    false
}

/// Post the hardware play/pause media-key event (NX_KEYTYPE_PLAY = 16) as a
/// system-defined event — the same HID event the physical F8 key produces,
/// and the same technique VoiceInk and Hammerspoon use.
#[cfg(target_os = "macos")]
fn post_media_play_pause_key() {
    const NSEVENT_TYPE_SYSTEM_DEFINED: usize = 14;
    const NX_SUBTYPE_AUX_CONTROL_BUTTONS: i16 = 8;
    const NX_KEYTYPE_PLAY: isize = 16;
    const K_CGHID_EVENT_TAP: u32 = 0;

    extern "C" {
        fn CGEventPost(tap: u32, event: *const std::ffi::c_void);
    }

    unsafe {
        let class = objc2::runtime::AnyClass::get(c"NSEvent").expect("NSEvent class");
        let origin = objc2_foundation::NSPoint::new(0.0, 0.0);
        // The worker thread has no run loop; without a pool the autoreleased
        // NSEvents from otherEventWithType: would leak for the process
        // lifetime on every layer-2 attempt.
        objc2::rc::autoreleasepool(|_| {
            for down in [true, false] {
                let state: isize = if down { 0xa } else { 0xb };
                let flags: usize = if down { 0xa00 } else { 0xb00 };
                let event: *mut objc2::runtime::AnyObject = objc2::msg_send![
                    class,
                    otherEventWithType: NSEVENT_TYPE_SYSTEM_DEFINED,
                    location: origin,
                    modifierFlags: flags,
                    timestamp: 0f64,
                    windowNumber: 0isize,
                    context: std::ptr::null_mut::<objc2::runtime::AnyObject>(),
                    subtype: NX_SUBTYPE_AUX_CONTROL_BUTTONS,
                    data1: (NX_KEYTYPE_PLAY << 16) | (state << 8),
                    data2: -1isize,
                ];
                if event.is_null() {
                    log::warn!("Failed to create media key NSEvent");
                    return;
                }
                let cg_event: *const std::ffi::c_void = objc2::msg_send![event, CGEvent];
                if cg_event.is_null() {
                    log::warn!("Media key NSEvent had no CGEvent");
                    return;
                }
                CGEventPost(K_CGHID_EVENT_TAP, cg_event);
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
    }
}

/// Mute the default output device. Returns `(was_muted_before, device_id)`
/// so resume can restore exactly this device's previous state even if the
/// system default changes mid-recording.
#[cfg(target_os = "macos")]
fn mute_default_output() -> Result<(bool, u32), String> {
    use coreaudio_sys::{
        kAudioDevicePropertyMute, kAudioDevicePropertyScopeOutput,
        kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyElementMain,
        kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, AudioObjectGetPropertyData,
        AudioObjectHasProperty, AudioObjectPropertyAddress, AudioObjectSetPropertyData,
    };

    unsafe {
        let mut device: u32 = 0;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let default_addr = AudioObjectPropertyAddress {
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        let status = AudioObjectGetPropertyData(
            kAudioObjectSystemObject,
            &default_addr,
            0,
            std::ptr::null(),
            &mut size,
            &mut device as *mut u32 as *mut std::ffi::c_void,
        );
        if status != 0 {
            return Err(format!("default output device lookup failed: {}", status));
        }

        let mute_addr = AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyMute,
            mScope: kAudioDevicePropertyScopeOutput,
            mElement: kAudioObjectPropertyElementMain,
        };
        if AudioObjectHasProperty(device, &mute_addr) == 0 {
            return Err("output device has no mute property".to_string());
        }

        let mut previous: u32 = 0;
        let status = AudioObjectGetPropertyData(
            device,
            &mute_addr,
            0,
            std::ptr::null(),
            &mut size,
            &mut previous as *mut u32 as *mut std::ffi::c_void,
        );
        if status != 0 {
            return Err(format!("mute state read failed: {}", status));
        }

        let value: u32 = 1;
        let status = AudioObjectSetPropertyData(
            device,
            &mute_addr,
            0,
            std::ptr::null(),
            std::mem::size_of::<u32>() as u32,
            &value as *const u32 as *const std::ffi::c_void,
        );
        if status != 0 {
            return Err(format!("mute set failed: {}", status));
        }

        Ok((previous != 0, device))
    }
}

/// Set the mute property of a specific output device. A `device_id` of 0
/// falls back to the current default (defensive only; the layered pause
/// always records the real id).
#[cfg(target_os = "macos")]
fn set_output_device_muted(device_id: u32, mute: bool) -> Result<(), String> {
    use coreaudio_sys::{
        kAudioDevicePropertyMute, kAudioDevicePropertyScopeOutput,
        kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyElementMain,
        kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, AudioObjectGetPropertyData,
        AudioObjectHasProperty, AudioObjectPropertyAddress, AudioObjectSetPropertyData,
    };

    unsafe {
        let device = if device_id != 0 {
            device_id
        } else {
            let mut device: u32 = 0;
            let mut size: u32 = std::mem::size_of::<u32>() as u32;
            let default_addr = AudioObjectPropertyAddress {
                mSelector: kAudioHardwarePropertyDefaultOutputDevice,
                mScope: kAudioObjectPropertyScopeGlobal,
                mElement: kAudioObjectPropertyElementMain,
            };
            let status = AudioObjectGetPropertyData(
                kAudioObjectSystemObject,
                &default_addr,
                0,
                std::ptr::null(),
                &mut size,
                &mut device as *mut u32 as *mut std::ffi::c_void,
            );
            if status != 0 {
                return Err(format!("default output device lookup failed: {}", status));
            }
            device
        };

        let mute_addr = AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyMute,
            mScope: kAudioDevicePropertyScopeOutput,
            mElement: kAudioObjectPropertyElementMain,
        };
        if AudioObjectHasProperty(device, &mute_addr) == 0 {
            return Err("output device has no mute property".to_string());
        }

        let value: u32 = if mute { 1 } else { 0 };
        let status = AudioObjectSetPropertyData(
            device,
            &mute_addr,
            0,
            std::ptr::null(),
            std::mem::size_of::<u32>() as u32,
            &value as *const u32 as *const std::ffi::c_void,
        );
        if status != 0 {
            return Err(format!("mute set failed: {}", status));
        }

        Ok(())
    }
}
