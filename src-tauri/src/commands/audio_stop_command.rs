use super::*;

#[tauri::command]
pub async fn stop_recording(
    app: AppHandle,
    state: State<'_, RecorderState>,
) -> Result<String, String> {
    stop_recording_with_mode(app, state, STOP_POST_ROLL, None).await
}

pub(crate) async fn stop_recording_with_mode(
    app: AppHandle,
    state: State<'_, RecorderState>,
    post_roll: Duration,
    expected_generation: Option<u64>,
) -> Result<String, String> {
    stop_recording_with_mode_at(
        app,
        state,
        post_roll,
        Instant::now(),
        expected_generation,
        false,
    )
    .await
}

/// A stop by the "dictate and send" shortcut: the take this stop owns, or
/// queues a stop for while it starts, becomes a send take.
pub(crate) async fn stop_recording_to_send(
    app: AppHandle,
    state: State<'_, RecorderState>,
    expected_generation: Option<u64>,
) -> Result<String, String> {
    stop_recording_with_mode_at(
        app,
        state,
        STOP_POST_ROLL,
        Instant::now(),
        expected_generation,
        true,
    )
    .await
}

pub(super) async fn stop_recording_with_mode_at(
    app: AppHandle,
    state: State<'_, RecorderState>,
    post_roll: Duration,
    stop_requested: Instant,
    expected_generation: Option<u64>,
    send: bool,
) -> Result<String, String> {
    log_start("RECORDING_STOP");
    log_with_context(
        log::Level::Debug,
        "Stop recording command",
        &[
            ("command", "stop_recording"),
            ("timestamp", chrono::Utc::now().to_rfc3339().as_str()),
        ],
    );

    let app_state = app.state::<AppState>();
    if expected_generation.is_none() && app_state.pending_start.cancel() {
        return Ok(String::new());
    }
    let (task_generation, state_before_queue) = app_state.pending_start.current_take(&app_state);
    stop_take(
        app,
        state,
        post_roll,
        stop_requested,
        expected_generation,
        state_before_queue,
        task_generation,
        send,
    )
    .await
}

/// One stop owns one take: context capture, guard admission and the recorder
/// stop all use the generation snapshotted at entry, never a later re-read.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stop_take(
    app: AppHandle,
    state: State<'_, RecorderState>,
    post_roll: Duration,
    stop_requested: Instant,
    expected_generation: Option<u64>,
    state_before_queue: RecordingState,
    task_generation: u64,
    send: bool,
) -> Result<String, String> {
    Box::pin(stop_take_with_action(
        app,
        state,
        post_roll,
        stop_requested,
        expected_generation,
        state_before_queue,
        task_generation,
        if send {
            StopAction::Send
        } else {
            StopAction::Normal
        },
    ))
    .await
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StopAction {
    Normal,
    Send,
    Silence,
}
