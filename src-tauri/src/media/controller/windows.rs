use std::sync::atomic::Ordering;

use super::MediaPauseController;

// ============================================
// Windows Implementation (GSMTC - Global System Media Transport Controls)
// ============================================
// Uses Windows.Media.Control APIs to properly detect playback state
// and use explicit pause/play (not toggle). Requires Windows 10 1809+.
#[cfg(target_os = "windows")]
impl MediaPauseController {
    fn try_pause_session(
        &self,
        session: &windows::Media::Control::GlobalSystemMediaTransportControlsSession,
    ) -> bool {
        // We can only resume a session we can re-identify later by its app id. If the id is
        // unreadable, pausing it would risk stranding it (or resuming the wrong player) at stop,
        // so skip it rather than break the resume-only-what-we-paused contract.
        let source_app_id = match session.SourceAppUserModelId().ok().map(|id| id.to_string()) {
            Some(id) if !id.is_empty() => id,
            _ => {
                log::debug!("Skipping media pause for a session with no readable app id");
                return false;
            }
        };
        match session.TryPauseAsync() {
            Ok(op) => match op.join() {
                Ok(true) => {
                    log::info!("Media paused successfully via GSMTC");
                    self.was_playing_before_recording
                        .store(true, Ordering::SeqCst);
                    *self.paused_session_source_app_user_model_id.lock() = Some(source_app_id);
                    true
                }
                Ok(false) => {
                    log::info!("GSMTC TryPauseAsync returned false; trying next candidate");
                    false
                }
                Err(e) => {
                    log::warn!("Failed to pause media: {:?}; trying next candidate", e);
                    false
                }
            },
            Err(e) => {
                log::warn!("Failed to request pause: {:?}; trying next candidate", e);
                false
            }
        }
    }

    pub(super) fn pause_if_playing_windows(&self) -> bool {
        use std::{thread, time::Duration};
        use windows::Media::Control::{
            GlobalSystemMediaTransportControlsSession,
            GlobalSystemMediaTransportControlsSessionManager,
            GlobalSystemMediaTransportControlsSessionPlaybackStatus,
        };

        // Get the session manager (blocking wait with .join())
        let manager = match GlobalSystemMediaTransportControlsSessionManager::RequestAsync() {
            Ok(op) => match op.join() {
                Ok(mgr) => mgr,
                Err(e) => {
                    log::warn!("Failed to get GSMTC session manager: {:?}", e);
                    return false;
                }
            },
            Err(e) => {
                log::warn!("Failed to request GSMTC session manager: {:?}", e);
                return false;
            }
        };

        fn is_playing(session: &GlobalSystemMediaTransportControlsSession) -> bool {
            let playback_info = match session.GetPlaybackInfo() {
                Ok(info) => info,
                Err(_) => return false,
            };

            let status = match playback_info.PlaybackStatus() {
                Ok(status) => status,
                Err(_) => return false,
            };

            status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing
        }

        fn timeline_position_ticks(
            session: &GlobalSystemMediaTransportControlsSession,
        ) -> Option<i64> {
            let timeline = session.GetTimelineProperties().ok()?;
            Some(timeline.Position().ok()?.Duration)
        }

        let mut current_session = manager.GetCurrentSession().ok();
        let current_id = current_session
            .as_ref()
            .and_then(|session| session.SourceAppUserModelId().ok().map(|id| id.to_string()));

        let mut all: Vec<(String, GlobalSystemMediaTransportControlsSession)> = Vec::new();
        if let Ok(sessions) = manager.GetSessions() {
            if let Ok(size) = sessions.Size() {
                for i in 0..size {
                    let session = match sessions.GetAt(i) {
                        Ok(session) => session,
                        Err(_) => continue,
                    };

                    // Keep the session even if its app id is unreadable (id is only used for
                    // dedup/ordering; resume bookkeeping is re-read on pause), so a playing but
                    // id-less session is still attempted.
                    let id = session
                        .SourceAppUserModelId()
                        .ok()
                        .map(|id| id.to_string())
                        .unwrap_or_default();

                    all.push((id, session));
                }
            }
        }

        if let Some(cid) = current_id.clone() {
            if !all.iter().any(|(id, _)| id == &cid) {
                if let Some(session) = current_session.take() {
                    all.push((cid, session));
                }
            }
        }

        let mut attempted: Vec<usize> = Vec::new();
        let mut had_reported_candidates = false;

        let mut phase1_order: Vec<usize> = Vec::new();
        if let Some(ref cid) = current_id {
            if let Some(idx) = all.iter().position(|(id, _)| id == cid) {
                phase1_order.push(idx);
            }
        }
        for (idx, (id, _)) in all.iter().enumerate() {
            if current_id.as_ref() != Some(id) {
                phase1_order.push(idx);
            }
        }

        for &idx in &phase1_order {
            let session = &all[idx].1;
            if !is_playing(session) {
                continue;
            }
            if !had_reported_candidates {
                had_reported_candidates = true;
                log::info!("Media is playing, pausing for recording...");
            }
            attempted.push(idx);
            if self.try_pause_session(session) {
                return true;
            }
        }

        // Fallback: some sessions occasionally report non-Playing states even while audio is
        // progressing. If we can observe timeline position advancing over a short interval,
        // treat it as playing and pause it.
        let mut timeline_probe: Vec<(usize, i64)> = Vec::new();
        for (idx, (_, session)) in all.iter().enumerate() {
            if attempted.contains(&idx) {
                continue;
            }
            let pos = timeline_position_ticks(session).unwrap_or(0);
            timeline_probe.push((idx, pos));
        }

        let mut timeline_candidates: Vec<usize> = Vec::new();
        let had_timeline_probe_entries = !timeline_probe.is_empty();

        if had_timeline_probe_entries {
            if let Some(ref current_session_id) = current_id {
                if let Some(pos) = timeline_probe
                    .iter()
                    .position(|(idx, _)| all[*idx].0 == *current_session_id)
                {
                    let current = timeline_probe.remove(pos);
                    timeline_probe.insert(0, current);
                }
            }

            thread::sleep(Duration::from_millis(120));

            // 1 tick = 100ns, so 50ms = 500_000 ticks.
            const DELTA_THRESHOLD_TICKS: i64 = 50 * 10_000;

            for (idx, before) in timeline_probe {
                let (id, session) = &all[idx];
                let after = timeline_position_ticks(session).unwrap_or(before);
                let delta = after.saturating_sub(before);

                if delta > DELTA_THRESHOLD_TICKS {
                    log::info!(
                        "Inferred playing session via timeline movement | source_app_id={} delta_ms={}",
                        id,
                        delta / 10_000
                    );
                    timeline_candidates.push(idx);
                }
            }
        }
        let had_timeline_candidates = !timeline_candidates.is_empty();
        for idx in timeline_candidates {
            let session = &all[idx].1;
            if self.try_pause_session(session) {
                return true;
            }
        }

        self.was_playing_before_recording
            .store(false, Ordering::SeqCst);
        *self.paused_session_source_app_user_model_id.lock() = None;

        if !had_reported_candidates && !had_timeline_candidates {
            log::info!("No playing media session found");
        } else {
            log::info!("No media session could be paused");
        }
        false
    }

    pub(super) fn resume_windows(&self) -> bool {
        use windows::Media::Control::GlobalSystemMediaTransportControlsSessionManager;

        log::info!("Resuming media playback via GSMTC...");

        // Get the session manager (blocking wait with .join())
        let manager = match GlobalSystemMediaTransportControlsSessionManager::RequestAsync() {
            Ok(op) => match op.join() {
                Ok(mgr) => mgr,
                Err(e) => {
                    log::warn!("Failed to get GSMTC session manager for resume: {:?}", e);
                    return false;
                }
            },
            Err(e) => {
                log::warn!(
                    "Failed to request GSMTC session manager for resume: {:?}",
                    e
                );
                return false;
            }
        };

        let paused_id = self.paused_session_source_app_user_model_id.lock().take();

        let session = if let Some(paused_id) = paused_id {
            let sessions = match manager.GetSessions() {
                Ok(sessions) => sessions,
                Err(e) => {
                    log::warn!("Failed to enumerate GSMTC sessions for resume: {:?}", e);
                    return false;
                }
            };

            let size = match sessions.Size() {
                Ok(size) => size,
                Err(e) => {
                    log::warn!("Failed to read GSMTC sessions size for resume: {:?}", e);
                    return false;
                }
            };

            let mut found = None;
            for i in 0..size {
                let session = match sessions.GetAt(i) {
                    Ok(session) => session,
                    Err(_) => continue,
                };

                let session_id = match session.SourceAppUserModelId() {
                    Ok(id) => id.to_string(),
                    Err(_) => continue,
                };

                if session_id == paused_id {
                    found = Some(session);
                    break;
                }
            }

            match found {
                Some(session) => session,
                None => {
                    log::info!("Paused media session is no longer available; skipping resume");
                    return false;
                }
            }
        } else {
            // We only resume the exact session we paused. With no stored id we must not guess —
            // resuming GetCurrentSession could play a player the user intentionally left paused.
            log::info!("No paused media session id recorded; skipping resume");
            return false;
        };

        // If it is already playing, don't send play.
        if let Ok(playback_info) = session.GetPlaybackInfo() {
            if let Ok(status) = playback_info.PlaybackStatus() {
                use windows::Media::Control::GlobalSystemMediaTransportControlsSessionPlaybackStatus;
                if status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing {
                    log::info!("Media already playing, skipping resume");
                    return false;
                }
            }
        }

        // Use explicit play (not toggle!)
        match session.TryPlayAsync() {
            Ok(op) => match op.join() {
                Ok(success) => {
                    if success {
                        log::info!("Media resumed successfully via GSMTC");
                        true
                    } else {
                        log::warn!("GSMTC TryPlayAsync returned false");
                        false
                    }
                }
                Err(e) => {
                    log::warn!("Failed to resume media: {:?}", e);
                    false
                }
            },
            Err(e) => {
                log::warn!("Failed to request play: {:?}", e);
                false
            }
        }
    }
}
