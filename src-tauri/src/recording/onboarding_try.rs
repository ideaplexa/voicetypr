//! Onboarding's First try: one dictation recorded and transcribed for the
//! setup window alone, before any trial or license. It never enters the
//! dictation pipeline, so nothing is pasted or typed, saved to History, kept
//! for retry, or offered to the tray, CLI, sharing or file jobs. The gate is
//! `license::access::try_allowance`. A try belongs to the armed First try
//! step: disarming, reloading, hiding or leaving the window ends it, and its
//! text is returned only if it still belongs when the engine answers.
use crate::audio::recorder::{AudioRecorder, CaptureInterrupt, RecordingReadiness};
use crate::commands::audio::route::{DesktopFile, TakeRoute};
use crate::license::access::{self, TRY_WINDOW};
use crate::transcription::request::CancellationToken;
use crate::{AppState, RecordingState};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tauri_plugin_store::StoreExt;

/// A try is a first sentence, not a transcription service.
const CAPTURE_LIMIT: Duration = Duration::from_secs(60);
/// A capped try the window never collected is thrown away after this.
const COLLECT_LIMIT: Duration = Duration::from_secs(30);
const READY_TIMEOUT: Duration = Duration::from_secs(5);
const GONE: &str = "That try ended. Try again.";
const DIRECTORY: &str = "onboarding-try";

static SLOT: Mutex<Option<Session>> = Mutex::new(None);
static SUBMISSION: Mutex<Option<(u64, u64, CancellationToken)>> = Mutex::new(None);
static SHORTCUT: Mutex<Option<(u32, TakeRoute)>> = Mutex::new(None);
static NEXT_PRESS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
/// The First try step is on screen, so the user's shortcut talks to it.
static ARMED: AtomicBool = AtomicBool::new(false);
/// Whether the setup window is in front, kept from window events so the
/// shortcut never waits on the UI thread.
static FOCUSED: AtomicBool = AtomicBool::new(false);
/// Every disarm, blur, close or reload ends the tries that began before it.
static EPOCH: AtomicU64 = AtomicU64::new(0);

enum CaptureState {
    Recording(AudioRecorder),
    Finished,
    Failed,
}

type Capture = Arc<Mutex<CaptureState>>;

struct Session {
    cancellation: CancellationToken,
    destination: Option<TakeRoute>,
    id: u64,
    epoch: u64,
    /// The try was counted, so its text may exist.
    charged: bool,
    decoding: bool, // A try decoding audio excludes another try.
    capture: Capture,
    interrupt: CaptureInterrupt,
    path: PathBuf,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancellation.cancel();
        SUBMISSION
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_if(|(id, _, _)| *id == self.id);
        end_capture(&self.capture).ok();
        let _ = std::fs::remove_file(&self.path);
        crate::runtime_pressure::activity_changed();
    }
}

/// Stops the microphone once; a later caller waits for and gets the same outcome.
fn end_capture(capture: &Capture) -> Result<(), String> {
    let mut state = capture.lock().unwrap_or_else(|e| e.into_inner());
    if let CaptureState::Recording(recorder) = &mut *state {
        let stopped = recorder.stop_recording();
        *state = if stopped.is_ok() {
            CaptureState::Finished
        } else {
            CaptureState::Failed
        };
    }
    match *state {
        CaptureState::Failed => Err("Could not finish the recording. Try again.".to_string()),
        _ => Ok(()),
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TryStarted {
    /// Opaque to the window; a string so no digits are lost on the way.
    id: String,
    /// Tries left on this device; `None` with a trial or license.
    left: Option<u32>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TryText {
    /// The engine's text, before library rules or Polish.
    heard: String,
    /// Optional cleanup by the user's enabled provider.
    cleaned: Option<String>,
}

fn lock() -> std::sync::MutexGuard<'static, Option<Session>> {
    SLOT.lock().unwrap_or_else(|e| e.into_inner())
}

fn current(session: &Session, id: u64) -> bool {
    session.id == id && session.epoch == EPOCH.load(Ordering::SeqCst)
}

/// Claims a counted, current try for decoding; it stays in the slot.
fn claim_for_decoding(
    slot: &mut Option<Session>,
    id: u64,
) -> Option<(Capture, PathBuf, u64, TakeRoute, CancellationToken)> {
    let session = slot
        .as_mut()
        .filter(|session| current(session, id) && session.charged && !session.decoding)?;
    session.decoding = true;
    Some((
        session.capture.clone(),
        session.path.clone(),
        session.epoch,
        session.destination.take()?,
        session.cancellation.clone(),
    ))
}

fn parse_id(id: &str) -> Option<u64> {
    u64::from_str_radix(id, 16).ok()
}

/// The text may be shown only if nothing ended the try since it was claimed.
fn may_reply(app: &AppHandle, epoch: u64) -> bool {
    epoch == EPOCH.load(Ordering::SeqCst) && step_in_front(app)
}

/// Takes the session only for the try that started it.
fn take_owned(slot: &mut Option<Session>, id: u64) -> Option<Session> {
    let session = slot.take_if(|session| session.id == id)?;
    session.cancellation.cancel();
    session.interrupt.interrupt();
    Some(session)
}

/// Drops every try that began before `epoch`.
fn take_stale(slot: &mut Option<Session>, epoch: u64) -> Option<Session> {
    let id = slot.as_ref().filter(|session| session.epoch < epoch)?.id;
    take_owned(slot, id)
}

/// While a try runs, the dictation recorder does not start.
pub(crate) fn active() -> bool {
    lock().is_some()
}

pub(crate) fn idle_for_update() -> bool {
    SLOT.try_lock().is_ok_and(|slot| slot.is_none())
}

/// Ends every try started so far, at once for its text and off this thread
/// for its microphone and file.
pub(crate) fn cancel() {
    let epoch = EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
    revoke_submission(|_, started| started < epoch);
    tauri::async_runtime::spawn_blocking(move || {
        let stale = take_stale(&mut lock(), epoch);
        drop(stale);
    });
}

pub(crate) fn forget_on_exit() {
    EPOCH.fetch_add(1, Ordering::SeqCst);
    revoke_submission(|_, _| true);
    if let Some(session) = lock().as_ref() {
        session.cancellation.cancel();
        session.interrupt.interrupt();
        let _ = std::fs::remove_file(&session.path);
    }
}

/// The setup window gained or lost focus; losing it ends any try.
pub(crate) fn focus_changed(focused: bool) {
    FOCUSED.store(focused, Ordering::SeqCst);
    if !focused {
        cancel();
    }
}

/// The setup window reloaded: the step is gone until it mounts again.
pub(crate) fn window_gone() {
    ARMED.store(false, Ordering::SeqCst);
    FOCUSED.store(false, Ordering::SeqCst);
    cancel();
}

/// Removes tries left by a quit or crash. Called at startup.
pub(crate) fn discard_leftovers(app: &AppHandle) {
    if let Ok(data) = app.path().app_data_dir() {
        let _ = std::fs::remove_dir_all(data.join(DIRECTORY));
    }
}

fn onboarding_open(app: &AppHandle) -> bool {
    let Ok(store) = app.store("settings") else {
        return false;
    };
    store
        .get("onboarding_completed")
        .map(|value| value.as_bool() == Some(false))
        .unwrap_or(true)
}

/// Uses the window events only, so it never waits on the UI thread.
pub(crate) fn step_in_front(app: &AppHandle) -> bool {
    ARMED.load(Ordering::SeqCst) && FOCUSED.load(Ordering::SeqCst) && onboarding_open(app)
}

fn window_allows(app: &AppHandle, window: &WebviewWindow) -> bool {
    ARMED.load(Ordering::SeqCst)
        && access::try_window_allows(
            window.label(),
            window.is_visible().unwrap_or(false),
            window.is_focused().unwrap_or(false),
            !onboarding_open(app),
        )
}

/// While the First try step is armed and its window is in front, the
/// dictation shortcut is handed to the step instead of the recorder.
pub(crate) fn claim_hotkey(app: &AppHandle, phase: keytrigger::KeyPhase) -> bool {
    if !step_in_front(app) {
        return false;
    }
    let pressed = matches!(phase, keytrigger::KeyPhase::Pressed);
    if pressed {
        let id = NEXT_PRESS.fetch_add(1, Ordering::Relaxed);
        let route = TakeRoute::capture(app);
        *SHORTCUT.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, route));
        let _ = app.emit_to("main", "onboarding-try-key", id);
    } else {
        let _ = app.emit_to("main", "onboarding-try-key", false);
    }
    true
}

#[tauri::command]
pub fn arm_onboarding_try(window: WebviewWindow, armed: bool) {
    if window.label() != "main" {
        return;
    }
    ARMED.store(armed, Ordering::SeqCst);
    if armed {
        FOCUSED.store(window.is_focused().unwrap_or(false), Ordering::SeqCst);
    } else {
        SHORTCUT.lock().unwrap_or_else(|e| e.into_inner()).take();
        cancel();
    }
}

/// Throws a try away: Esc Esc in the setup window, or a start the window no
/// longer wants. Only that try ends, so a newer one keeps going.
#[tauri::command]
pub fn cancel_onboarding_try(window: WebviewWindow, id: Option<String>) {
    if window.label() != "main" {
        return;
    }
    match id.as_deref().and_then(parse_id) {
        Some(id) => discard(id),
        None => cancel(),
    }
}

#[tauri::command]
pub async fn get_onboarding_try(app: AppHandle) -> access::TryAllowance {
    access::try_allowance(&app).await
}

fn try_path(app: &AppHandle, id: u64) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|_| "Could not prepare the try".to_string())?
        .join(DIRECTORY);
    crate::recording::file_jobs::private_directory(&dir)
        .map_err(|_| "Could not prepare the try".to_string())?;
    Ok(dir.join(format!("try-{id:016x}.wav")))
}

fn admit(
    app: &AppHandle,
    id: u64,
    epoch: u64,
    device: Option<String>,
    destination: TakeRoute,
) -> Result<tokio::sync::oneshot::Receiver<RecordingReadiness>, String> {
    crate::audio::mic_test::stop_all();
    let mut slot = lock();
    let state = app.state::<AppState>();
    if slot.is_some()
        || !state.update_handoff.allows_start()
        || !matches!(
            state.get_current_state(),
            RecordingState::Idle | RecordingState::Error
        )
    {
        return Err("Dictation is busy. Try again in a moment.".to_string());
    }
    if epoch != EPOCH.load(Ordering::SeqCst) {
        return Err(TRY_WINDOW.to_string());
    }
    let path = try_path(app, id)?;
    let current = TakeRoute::capture(app);
    let valid = match &destination {
        TakeRoute::CapturedDirect { engine, .. } => current.direct() && current.admits(app, engine),
        _ => current == destination,
    };
    if !valid {
        return Err(super::origin::REFUSED.into());
    }
    let mut recorder = AudioRecorder::new();
    let interrupt = CaptureInterrupt::default();
    let ready = recorder.start_recording(
        path.to_str().ok_or("Could not prepare the try")?,
        device,
        false,
        id,
        interrupt.clone(),
        Arc::new(|| false),
        None,
        Instant::now(),
    )?;
    super::onboarding_try_level::spawn(app, id, &mut recorder);
    let cancellation = CancellationToken::new();
    *SUBMISSION.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, epoch, cancellation.clone()));
    *slot = Some(Session {
        cancellation,
        destination: Some(destination),
        id,
        epoch,
        charged: false,
        decoding: false,
        capture: Arc::new(Mutex::new(CaptureState::Recording(recorder))),
        interrupt,
        path,
    });
    Ok(ready)
}

/// Counts the try under the slot lock, so two starts never share a count.
fn charge(
    app: &AppHandle,
    id: u64,
    allowance: access::TryAllowance,
) -> Result<Option<u32>, String> {
    let mut slot = lock();
    let session = slot
        .as_mut()
        .filter(|session| current(session, id))
        .ok_or_else(|| TRY_WINDOW.to_string())?;
    if !step_in_front(app) {
        return Err(TRY_WINDOW.to_string());
    }
    let left = access::spend_try(app, allowance)?;
    session.charged = true;
    Ok(left)
}

fn revoke_submission(matches: impl FnOnce(u64, u64) -> bool) {
    let submission = SUBMISSION.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((id, epoch, token)) = submission.as_ref() {
        if matches(*id, *epoch) {
            token.cancel();
        }
    }
}

fn discard(id: u64) {
    revoke_submission(|active, _| active == id);
    tauri::async_runtime::spawn_blocking(move || {
        let owned = take_owned(&mut lock(), id);
        drop(owned);
    });
}

/// Ends the capture at the limit, and throws the try away if the window
/// never collects it.
fn watch(app: AppHandle, id: u64) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(CAPTURE_LIMIT).await;
        let capture = lock()
            .as_ref()
            .filter(|session| session.id == id)
            .map(|session| session.capture.clone());
        let Some(capture) = capture else {
            return;
        };
        let ended = tauri::async_runtime::spawn_blocking(move || end_capture(&capture)).await;
        let _ = app.emit_to("main", "onboarding-try-capped", format!("{id:016x}"));
        if matches!(ended, Ok(Ok(()))) {
            tokio::time::sleep(COLLECT_LIMIT).await;
        }
        tauri::async_runtime::spawn_blocking(move || {
            let uncollected = {
                let mut slot = lock();
                if slot
                    .as_ref()
                    .is_some_and(|session| session.id == id && !session.decoding)
                {
                    take_owned(&mut slot, id)
                } else {
                    None
                }
            };
            drop(uncollected);
        });
    });
}

#[tauri::command]
pub async fn start_onboarding_try(
    app: AppHandle,
    window: WebviewWindow,
    press: Option<u32>,
) -> Result<TryStarted, String> {
    let route = match press {
        Some(id) => {
            SHORTCUT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take_if(|(key, _)| *key == id)
                .ok_or(GONE)?
                .1
        }
        None => TakeRoute::capture(&app),
    };
    let _starting = app.state::<AppState>().update_handoff.admit_work()?;
    let epoch = EPOCH.load(Ordering::SeqCst);
    if !window_allows(&app, &window) {
        return Err(TRY_WINDOW.to_string());
    }
    FOCUSED.store(true, Ordering::SeqCst);
    let allowance = access::try_allowance(&app).await;
    if allowance == access::TryAllowance::UsedUp {
        return Err(access::TRY_USED_UP.to_string());
    }
    let settings = crate::commands::settings::get_settings(app.clone()).await?;
    if route != TakeRoute::capture(&app) || !route.accepts_engine(&settings.current_model_engine) {
        return Err(super::origin::REFUSED.into());
    }
    let destination = route.at_capture(&settings.current_model_engine, &settings.current_model);
    let device = settings.selected_microphone;
    let id = uuid::Uuid::new_v4().as_u64_pair().0;
    let admitted = app.clone();
    let ready = tauri::async_runtime::spawn_blocking(move || {
        admit(&admitted, id, epoch, device, destination)
    })
    .await
    .map_err(|_| "Could not start the try".to_string())??;
    watch(app.clone(), id);
    if !matches!(
        tokio::time::timeout(READY_TIMEOUT, ready).await,
        Ok(Ok(RecordingReadiness::Ready { .. }))
    ) {
        discard(id);
        return Err("Could not start the microphone".to_string());
    }
    let charging = app.clone();
    let charged = tauri::async_runtime::spawn_blocking(move || charge(&charging, id, allowance))
        .await
        .unwrap_or_else(|_| Err(TRY_WINDOW.to_string()));
    match charged {
        Ok(left) => Ok(TryStarted {
            id: format!("{id:016x}"),
            left,
        }),
        Err(error) => {
            discard(id);
            Err(error)
        }
    }
}

#[tauri::command]
pub async fn stop_onboarding_try(
    app: AppHandle,
    window: WebviewWindow,
    id: String,
) -> Result<TryText, String> {
    let _finishing = app.state::<AppState>().update_handoff.admit_work()?;
    if window.label() != "main" {
        return Err(TRY_WINDOW.to_string());
    }
    let id = parse_id(&id).ok_or_else(|| GONE.to_string())?;
    let (capture, path, epoch, destination, cancellation) =
        tauri::async_runtime::spawn_blocking(move || claim_for_decoding(&mut lock(), id))
            .await
            .ok()
            .flatten()
            .ok_or_else(|| GONE.to_string())?;
    // From here this call owns the try's cleanup.
    let finished = tauri::async_runtime::spawn_blocking(move || end_capture(&capture))
        .await
        .unwrap_or_else(|_| Err(GONE.to_string()));
    let result = match finished {
        Ok(()) if may_reply(&app, epoch) => {
            transcribe(&app, &path, destination, cancellation).await
        }
        Ok(()) => Err(GONE.to_string()),
        Err(error) => Err(error),
    };
    discard(id);
    let heard = result?;
    if !may_reply(&app, epoch) {
        return Err(GONE.to_string());
    }
    let config = crate::writing::job_pipeline_config(&app, None).ok();
    let cleaned = first_try_cleanup(
        config.as_ref().is_some_and(|c| c.polishes()),
        || may_reply(&app, epoch),
        async {
            use crate::ai::polish;
            let (provider, model) =
                crate::commands::ai::selected_ai_provider_and_model(&app).ok()?;
            let runtime =
                crate::commands::ai::prepare_polish_runtime(&app, &provider, &model).ok()?;
            let options = crate::ai::EnhancementOptions {
                preset: config.as_ref()?.preset,
            };
            // First Try has no destination, clipboard reference or translation target.
            let prompt = polish::assemble_prompt(
                &options,
                None,
                None,
                None,
                None,
                crate::ai::keep_words::read(&app),
            );
            let result = polish::execute_prompt(
                &runtime,
                &heard,
                prompt,
                None,
                &mut polish::PolishTimings::default(),
                false,
            )
            .await
            .ok()?;
            Some(result.output_text)
        },
    )
    .await;
    if !may_reply(&app, epoch) {
        return Err(GONE.to_string());
    }
    Ok(TryText { heard, cleaned })
}

async fn first_try_cleanup(
    provider_enabled: bool,
    still_current: impl Fn() -> bool,
    cleanup: impl std::future::Future<Output = Option<String>>,
) -> Option<String> {
    if !provider_enabled || !still_current() {
        return None;
    }
    tokio::select! {
        result = cleanup => result,
        () = async {
            while still_current() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        } => None,
    }
}

async fn transcribe(
    app: &AppHandle,
    path: &Path,
    destination: TakeRoute,
    cancellation: CancellationToken,
) -> Result<String, String> {
    let (model, engine, peer) = match destination {
        TakeRoute::CapturedDirect { engine, model } => (model, Some(engine), None),
        TakeRoute::Remote {
            peer: Some(peer), ..
        } => (String::new(), None, Some(super::origin::Origin::Peer(peer))),
        _ => return Err(super::origin::REFUSED.into()),
    };
    let (result, _) = crate::commands::audio::transcribe_upload_audio(
        app,
        &path.to_string_lossy(),
        model,
        engine,
        None,
        None,
        None,
        None,
        false,
        Some(&DesktopFile::first_try(peer, cancellation)),
        None,
    )
    .await
    .map_err(|_| "Voicetypr could not transcribe that. Try again.".to_string())?;
    Ok(result.raw_text.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn first_try_never_submits_without_an_enabled_provider_or_after_leaving() {
        for (enabled, current) in [(false, true), (true, false)] {
            let cleaned = first_try_cleanup(enabled, || current, async {
                panic!("unexpected Polish request")
            })
            .await;
            assert_eq!(cleaned, None);
        }
        let cleaned = first_try_cleanup(true, || true, async { Some("Clean.".into()) }).await;
        assert_eq!(cleaned.as_deref(), Some("Clean."));
    }

    fn session(id: u64, epoch: u64, path: PathBuf) -> Session {
        Session {
            cancellation: CancellationToken::new(),
            destination: Some(TakeRoute::Direct),
            id,
            epoch,
            charged: true,
            decoding: false,
            capture: Arc::new(Mutex::new(CaptureState::Finished)),
            interrupt: CaptureInterrupt::default(),
            path,
        }
    }

    #[test]
    fn only_the_try_that_started_can_take_its_text() {
        let dir = tempfile::tempdir().unwrap();
        let epoch = EPOCH.load(Ordering::SeqCst);
        let mut slot = Some(session(7, epoch, dir.path().join("try-7.wav")));
        assert!(claim_for_decoding(&mut slot, 6).is_none());
        assert!(claim_for_decoding(&mut slot, 7).is_some());
        assert!(
            claim_for_decoding(&mut slot, 7).is_none(),
            "one decode per try"
        );
        assert!(take_owned(&mut slot, 6).is_none());
        assert_eq!(take_owned(&mut slot, 7).map(|s| s.id), Some(7));
    }

    #[test]
    fn retiring_the_try_stops_a_claimed_decode_from_submitting_audio() {
        let dir = tempfile::tempdir().unwrap();
        let epoch = EPOCH.load(Ordering::SeqCst);
        let mut slot = Some(session(8, epoch, dir.path().join("try-8.wav")));
        let (_, _, _, _, cancellation) = claim_for_decoding(&mut slot, 8).unwrap();
        *SUBMISSION.lock().unwrap() = Some((8, epoch, cancellation.clone()));
        let _contended = lock();
        revoke_submission(|id, _| id == 9);
        assert!(!cancellation.is_cancelled());
        revoke_submission(|id, _| id == 8);
        assert!(cancellation.is_cancelled());
    }

    #[test]
    fn an_uncounted_try_gives_no_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut uncounted = session(
            3,
            EPOCH.load(Ordering::SeqCst),
            dir.path().join("try-3.wav"),
        );
        uncounted.charged = false;
        let mut slot = Some(uncounted);
        assert!(claim_for_decoding(&mut slot, 3).is_none());
    }

    #[test]
    fn leaving_the_step_ends_only_the_tries_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut slot = Some(session(1, 4, dir.path().join("try-1.wav")));
        assert!(
            take_stale(&mut slot, 4).is_none(),
            "a try started after the cancel stays"
        );
        assert!(take_stale(&mut slot, 5).is_some());
    }

    #[test]
    fn a_cancelled_try_is_interrupted_before_its_cleanup_worker_drops_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut slot = Some(session(1, 4, dir.path().join("try-1.wav")));
        let signal = slot.as_ref().unwrap().interrupt.clone();
        assert!(take_owned(&mut slot, 2).is_none());
        assert!(!signal.is_interrupted());
        let retired = take_stale(&mut slot, 5).unwrap();
        assert!(signal.is_interrupted());
        drop(retired);
    }

    #[test]
    fn a_failed_capture_stays_failed_for_every_caller() {
        let capture: Capture = Arc::new(Mutex::new(CaptureState::Failed));
        assert!(end_capture(&capture).is_err());
        assert!(end_capture(&capture).is_err());
        let finished: Capture = Arc::new(Mutex::new(CaptureState::Finished));
        assert!(end_capture(&finished).is_ok());
    }

    #[test]
    fn try_ids_survive_the_window_as_text() {
        let id = u64::MAX - 1;
        assert_eq!(parse_id(&format!("{id:016x}")), Some(id));
        assert_eq!(parse_id("1.8446744073709552e19"), None);
    }

    #[test]
    fn an_ended_try_leaves_no_audio_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("try-3.wav");
        std::fs::write(&path, b"RIFF").unwrap();
        drop(session(3, 0, path.clone()));
        assert!(!path.exists());
    }
}
