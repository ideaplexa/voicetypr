use std::path::PathBuf;

use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;

use crate::commands::dictation_telemetry::DictationCompletionGuard;
use crate::commands::recording_runtime::RecordingRuntime;
use crate::recording::take::TakeId;
use crate::{AppState, RecordingState};

use super::admission::newer_on_mic;
use super::core::{Phase, Turn, MIC_FREE_DEADLINE, RECHECK};
use super::operations::{owns_pill, track_task};
use super::state::{is_alive, is_command, queue, set_phase, with_record, Ticket, TAKES};

async fn wait_for(mut turn: impl FnMut() -> Turn) -> bool {
    let mut rx = TAKES.changed.subscribe();
    loop {
        match turn() {
            Turn::Go => return true,
            Turn::Gone => return false,
            Turn::Wait => {}
        }
        tokio::select! {
            _ = rx.changed() => {}
            _ = tokio::time::sleep(RECHECK) => {}
        }
    }
}

/// Waits for every older take to finish transcribing, then marks this take
/// Transcribing. False when the take was cancelled while it waited.
pub(crate) async fn wait_to_transcribe<R: RecordingRuntime>(
    app: &AppHandle<R>,
    generation: u64,
) -> bool {
    if !is_alive(generation) {
        return true; // A take outside the queue (no record) runs as it always did.
    }
    if queue().transcribe_turn(generation) == Turn::Wait {
        if let Some(audio) = with_record(generation, |r| r.audio.clone()).flatten() {
            index_audio(app, generation, audio, Phase::Waiting).await;
        }
    }
    let go = wait_for(|| queue().transcribe_turn(generation)).await;
    // Transcribing now (or cancelled): its audio leaves the kept index.
    let waiting = with_record(generation, |r| r.waiting.take()).flatten();
    drop(waiting);
    if go {
        set_phase(app, generation, Phase::Transcribing);
    }
    go
}

/// A take that has to wait puts its audio in the kept index, so a quit or a
/// crash leaves it recoverable (design note (a)). Only where failed recordings
/// may be kept on disk, as the kept card's own clips are. The entry is the
/// take's only while it still waits in \`phase\`.
async fn index_audio<R: RecordingRuntime>(
    app: &AppHandle<R>,
    generation: u64,
    audio: PathBuf,
    phase: Phase,
) {
    if is_command(generation) {
        return;
    }
    let on_disk = app.store("settings").ok().is_some_and(|store| {
        let setting =
            |key: &str, default: bool| store.get(key).and_then(|v| v.as_bool()).unwrap_or(default);
        setting("save_recordings", false) || setting("save_failed_recordings", true)
    });
    let Ok(data) = app.path().app_data_dir() else {
        return;
    };
    if !on_disk {
        return;
    }
    let indexed = tauri::async_runtime::spawn_blocking(move || {
        crate::recording::kept::WaitingAudio::index(
            &data,
            &audio,
            super::origin::Origin::for_take(generation),
        )
    })
    .await
    .ok()
    .flatten();
    let Some(indexed) = indexed else {
        return;
    };
    let mut slot = Some(indexed);
    with_record(generation, |r| {
        if r.alive() && r.phase == phase {
            r.waiting = slot.take();
        }
    });
    if slot.is_none() {
        log::debug!("take {generation} audio kept while it waits");
    }
    // Cancelled or moved on meanwhile: the entry goes again at once, outside the lock.
    drop(slot);
}

/// What a take is about to land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Landing {
    /// Text or keys into an app: also waits until no newer take is on the mic.
    Text,
    /// Only a card or note about this take.
    Outcome,
}

/// Marks the take transcribed and waits for its turn to land: every older take
/// settled, and for text, no newer take on the mic. False when the take was
/// cancelled while it waited.
pub(crate) async fn wait_to_land<R: RecordingRuntime>(
    app: &AppHandle<R>,
    generation: u64,
    landing: Landing,
) -> bool {
    if !is_alive(generation) {
        return true;
    }
    set_phase(app, generation, Phase::Ready);
    let state = app.state::<AppState>();
    let go = wait_for(|| {
        let turn = queue().land_turn(generation);
        match turn {
            Turn::Go if landing == Landing::Text && newer_on_mic(&state, generation) => Turn::Wait,
            turn => turn,
        }
    })
    .await;
    if go {
        set_phase(app, generation, Phase::Delivering);
    }
    go
}

/// A start pressed while the mic is stopping waits here until the stream has
/// dropped and the stopped take has moved on. False if the mic stayed busy.
pub(crate) async fn wait_until_mic_free<R: RecordingRuntime>(app: &AppHandle<R>) -> bool {
    let state = app.state::<AppState>();
    tokio::time::timeout(
        MIC_FREE_DEADLINE,
        wait_for(|| {
            if state.get_current_state() == RecordingState::Stopping {
                Turn::Wait
            } else {
                Turn::Go
            }
        }),
    )
    .await
    .unwrap_or(false)
}
/// A take that ends at its stop (no audio, no speech, no settings) still
/// reports in start order: while an older take is unfinished its card waits,
/// and the take keeps its place. Alone, it reports at once, as before the queue.
pub(crate) async fn report_in_order<R, F>(
    app: &AppHandle<R>,
    generation: u64,
    ticket: Option<Ticket>,
    report: F,
) where
    R: RecordingRuntime,
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if !waits_for_older(generation) {
        report.await;
        drop(ticket);
        return;
    }
    // Nothing to transcribe: the takes behind it need not wait for it.
    set_phase(app, generation, Phase::Ready);
    let app = app.clone();
    let task = tokio::spawn(async move {
        // A cancel that came before this task was the take's own still wins.
        if wait_to_land(&app, generation, Landing::Outcome).await
            && !app.state::<AppState>().is_take_cancelled(generation)
        {
            report.await;
        }
        drop(ticket);
    });
    // The take's task: cancelling the take aborts the report and settles it.
    if let Err(task) = track_task(generation, task) {
        task.abort();
    }
}

/// While an older take is unfinished, a take that ends at its stop reports
/// only at its turn.
pub(crate) fn waits_for_older(generation: u64) -> bool {
    let queue = queue();
    queue
        .takes
        .get(&generation)
        .is_some_and(|r| queue.older_alive(r.owner, generation).next().is_some())
}

/// [`report_in_order`] for a take kept at its stop: its kept card.
pub(crate) async fn keep_in_order(
    app: &AppHandle,
    generation: u64,
    ticket: Option<Ticket>,
    path: &std::path::Path,
    kind: crate::recording::island::RecoveryKind,
    completion: DictationCompletionGuard,
) {
    kept_in_order(
        app,
        generation,
        ticket,
        path.to_owned(),
        kind,
        false,
        completion,
    )
    .await;
}

/// [`keep_in_order`] when the mic sent only silence: the note, then the card.
pub(crate) async fn keep_silent_in_order(
    app: &AppHandle,
    generation: u64,
    ticket: Option<Ticket>,
    path: &std::path::Path,
    kind: crate::recording::island::RecoveryKind,
    completion: DictationCompletionGuard,
) {
    kept_in_order(
        app,
        generation,
        ticket,
        path.to_owned(),
        kind,
        true,
        completion,
    )
    .await;
}

async fn kept_in_order(
    app: &AppHandle,
    generation: u64,
    ticket: Option<Ticket>,
    path: PathBuf,
    kind: crate::recording::island::RecoveryKind,
    mic_silent: bool,
    completion: DictationCompletionGuard,
) {
    let completion = completion.awaiting_recovery();
    settle_in_order(
        app,
        generation,
        ticket,
        &path,
        move |app, path| async move {
            let _completion = completion;
            if mic_silent && kind != crate::recording::island::RecoveryKind::NoAudio {
                let note = crate::outcome::Outcome::Note(crate::outcome::Note::MicSilent);
                crate::outcome::present(&app, crate::outcome::Scope::take(generation), note);
            }
            crate::recording::kept::handoff(&app, generation, &path, kind).await;
        },
    )
    .await;
}

/// The one way a take that ends at its stop reports: in start order, through
/// [`report_in_order`]. The capture stays on disk until the report has it,
/// however long it waits.
pub(crate) async fn settle_in_order<R, F, Fut>(
    app: &AppHandle<R>,
    generation: u64,
    ticket: Option<Ticket>,
    audio: &std::path::Path,
    report: F,
) where
    R: RecordingRuntime,
    F: FnOnce(AppHandle<R>, PathBuf) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let capture = crate::recording::storage::CaptureFiles::for_path(audio);
    let report = report(app.clone(), audio.to_owned());
    report_in_order(app, generation, ticket, async move {
        let _capture = capture;
        report.await;
    })
    .await;
    // Still waiting for its turn: a quit or a crash meanwhile leaves it recoverable.
    if is_alive(generation) {
        index_audio(app, generation, audio.to_owned(), Phase::Ready).await;
    }
}

/// A take that stops with no engine to transcribe it (no model, no key, the
/// remote offline): its audio is kept and the refusal says what is missing,
/// in start order.
pub(crate) async fn refuse_missing_engine(
    app: &AppHandle,
    audio_path: &std::path::Path,
    generation: u64,
    log_message: &str,
    user_message: &str,
    ticket: Option<Ticket>,
    completion: DictationCompletionGuard,
) -> Result<String, String> {
    use crate::state::app_state::update_recording_state_for;
    if crate::recording::take::abandoned(generation) {
        return Err("Dictation discarded".into());
    }
    log::error!("{}", log_message);
    let take = Some(TakeId::new(generation));
    let message = user_message.to_string();
    // Behind an older take, the card alone says it at the take's turn.
    if !waits_for_older(generation) {
        update_recording_state_for(app, take, RecordingState::Error, Some(message.clone()));
    }
    let kind = if log_message == "Selected remote unavailable" {
        crate::recording::island::RecoveryKind::RemoteOffline
    } else {
        crate::recording::island::RecoveryKind::ModelMissing
    };
    let cloud_key_missing = log_message.contains("key not configured");
    let completion = completion.awaiting_recovery();
    settle_in_order(
        app,
        generation,
        ticket,
        audio_path,
        move |app, path| async move {
            let _completion = completion;
            crate::recording::kept::handoff(&app, generation, &path, kind).await;
            crate::outcome::present(
                &app,
                crate::outcome::Scope::take(generation),
                crate::outcome::Outcome::Refused(crate::outcome::Refusal::EngineMissing {
                    cloud_key_missing,
                    message,
                }),
            );
            if owns_pill(generation)
                && crate::commands::audio::should_hide_pill(&app).await
                && !crate::recording::kept::has_generation(generation)
            {
                if let Err(e) = crate::commands::window::hide_pill_widget(app.clone()).await {
                    log::error!("Failed to hide pill window: {}", e);
                }
            }
        },
    )
    .await;
    update_recording_state_for(app, take, RecordingState::Idle, None);
    Err(log_message.to_string())
}
