//! The microphone level of a first try, sent to setup while it listens so its bars move with the
//! user's own voice. Display only: capture is untouched, and nothing here runs on the audio callback.
use crate::audio::recorder::AudioRecorder;
use crate::pill::level::LevelMapper;
use std::{
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};

const TICK: Duration = Duration::from_millis(33);

#[derive(Clone, serde::Serialize)]
struct TryLevel {
    id: String,
    level: f64,
}

/// Follows the try's level until its capture ends.
pub(super) fn spawn(app: &AppHandle, id: u64, recorder: &mut AudioRecorder) {
    let Some(receiver) = recorder.take_audio_level_receiver() else {
        return;
    };
    let app = app.clone();
    let id = format!("{id:016x}");
    std::thread::spawn(move || {
        follow(&receiver, TICK, |level| {
            let id = id.clone();
            let _ = app.emit_to("main", "onboarding-try-level", TryLevel { id, level });
        })
    });
}

/// Sends the loudest level of each tick, mapped as the pill maps it. Returns when the sender is gone.
fn follow(receiver: &Receiver<f64>, tick: Duration, mut send: impl FnMut(f64)) {
    let mut mapper = LevelMapper::new();
    let mut peak = 0.0_f64;
    let mut deadline = Instant::now() + tick;
    loop {
        match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(level) => peak = peak.max(level),
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                // Levels queued behind the deadline still count toward this tick.
                peak = receiver.try_iter().fold(peak, f64::max);
                send(mapper.map(peak, tick.as_secs_f64()));
                peak = 0.0;
                deadline = Instant::now() + tick;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn bars_follow_the_voice_and_stop_with_the_capture() {
        let (sender, receiver) = mpsc::sync_channel(8);
        let mut sent = Vec::new();
        let mut sender = Some(sender);
        sender.as_ref().unwrap().send(0.3).unwrap();
        follow(&receiver, Duration::from_millis(5), |level| {
            sent.push(level);
            // One loud tick, one silent tick, then the capture ends.
            if sent.len() == 2 {
                sender = None;
            }
        });
        assert_eq!(sent.len(), 2);
        assert!(sent[0] > 0.3, "speech must be visible: {sent:?}");
        assert_eq!(sent[1], 0.0, "silence must stay flat");
    }
}
