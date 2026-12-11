use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tauri::{AppHandle, Manager};
use tauri_plugin_store::StoreExt;

use super::{ParakeetManager, PreloadOutcome};
use crate::parakeet::error::ParakeetError;
use crate::parakeet::messages::{ParakeetResponse, ParakeetSegment};
use crate::parakeet::onnx::own_v3::{self, Outcome, Pilot, Placement, WindowsPilot};
use crate::parakeet::onnx::resident::{self, WHISPER_RUNS};
use crate::parakeet::onnx::{session::Admission, LOCAL_MODEL_GATE};
use crate::transcription::engine_priority::ENGINE;
use crate::whisper::cache::TranscriberCache;
use crate::whisper::manager::WhisperManager;

type RemoteCache = Option<Arc<Mutex<TranscriberCache>>>;

#[derive(Default)]
struct Counter {
    outcome: Option<Outcome>,
    placement: Placement,
    rtf: f64,
}

impl Counter {
    fn for_take(pilot: Pilot) -> Self {
        Self {
            outcome: match pilot {
                Pilot::Off => None,
                Pilot::TryOwn => Some(Outcome::LoadFailed),
                Pilot::Fallback(reason) => Some(reason),
            },
            ..Self::default()
        }
    }
}

impl Drop for Counter {
    fn drop(&mut self) {
        if let Some(outcome) = self.outcome {
            own_v3::report(outcome, self.rtf, self.placement);
        }
    }
}

enum Choice {
    Own {
        directory: PathBuf,
        fallback: Option<PathBuf>,
    },
    Ort {
        directory: Option<PathBuf>,
        reason: Option<Outcome>,
    },
}

impl ParakeetManager {
    pub(super) async fn stage_published_pilot(&self, app: &AppHandle, model_name: &str) {
        let pilot = own_v3::candidate(app, model_name);
        if pilot != Pilot::TryOwn {
            return;
        }
        WindowsPilot::install_if_published(
            &self.onnx_root(),
            &self.http,
            &self.onnx,
            Arc::new(AtomicBool::new(false)),
        )
        .await;
    }

    async fn choose_windows_locked(
        &self,
        pilot: Pilot,
        cancel: &AtomicBool,
    ) -> Result<Choice, ParakeetError> {
        let paths = match pilot {
            Pilot::TryOwn => WindowsPilot::new(&self.onnx_root()),
            Pilot::Off => {
                return Ok(Choice::Ort {
                    directory: None,
                    reason: None,
                })
            }
            Pilot::Fallback(reason) => {
                return Ok(Choice::Ort {
                    directory: None,
                    reason: Some(reason),
                })
            }
        };
        require_running(cancel)?;
        if paths.quick_check() && self.onnx.is_loaded(&paths.own) {
            return Ok(Choice::Own {
                directory: paths.own,
                fallback: None,
            });
        }
        if let Some(reason) = self.onnx.pilot_fallback() {
            let directory = match paths.comparator_loaded(&self.onnx) {
                Some(directory) => Some(directory),
                None if reason != Outcome::UnverifiedComparator => {
                    let comparator = paths.verify_comparator(cancel).await;
                    require_running(cancel)?;
                    comparator
                }
                None => None,
            };
            return Ok(Choice::Ort {
                directory,
                reason: Some(reason),
            });
        }
        let comparator = paths.verify_comparator(cancel).await;
        require_running(cancel)?;
        if comparator.is_none() {
            self.onnx
                .latch_pilot_fallback(Outcome::UnverifiedComparator);
            return Ok(Choice::Ort {
                directory: None,
                reason: Some(Outcome::UnverifiedComparator),
            });
        }
        let own = paths.verify_own(cancel).await;
        require_running(cancel)?;
        if !own {
            self.onnx.latch_pilot_fallback(Outcome::UnverifiedPackage);
            return Ok(Choice::Ort {
                directory: comparator,
                reason: Some(Outcome::UnverifiedPackage),
            });
        }
        Ok(Choice::Own {
            directory: paths.own,
            fallback: comparator,
        })
    }

    pub(super) async fn preload_windows_locked(
        &self,
        app: &AppHandle,
        model_name: &str,
        cancel: Arc<AtomicBool>,
        remote_cache: RemoteCache,
    ) -> Result<(), ParakeetError> {
        let pilot = own_v3::candidate(app, model_name);
        let directory = match self.choose_windows_locked(pilot, &cancel).await? {
            Choice::Own {
                directory,
                fallback,
            } => {
                match self
                    .load_onnx_locked(app, directory, Arc::clone(&cancel), remote_cache.clone())
                    .await
                {
                    Ok(()) => return Ok(()),
                    Err(_) => {
                        require_running(&cancel)?;
                        self.onnx
                            .ensure_not_shutdown()
                            .map_err(ParakeetError::Unavailable)?;
                        self.onnx.latch_pilot_fallback(Outcome::LoadFailed);
                        fallback
                    }
                }
            }
            Choice::Ort { directory, .. } => directory,
        };
        self.load_onnx_locked(
            app,
            self.ort_directory(model_name, directory)?,
            cancel,
            remote_cache,
        )
        .await
    }

    fn ort_directory(
        &self,
        model_name: &str,
        verified: Option<PathBuf>,
    ) -> Result<PathBuf, ParakeetError> {
        match verified {
            Some(directory) => Ok(directory),
            None => self.onnx_model_dir(model_name),
        }
    }

    async fn admit_windows_locked(
        &self,
        app: &AppHandle,
        model_name: &str,
        pilot: Pilot,
        cancel: &Arc<AtomicBool>,
        counter: &mut Counter,
    ) -> Result<Admission, ParakeetError> {
        let verified = match self.choose_windows_locked(pilot, cancel).await? {
            Choice::Own {
                directory,
                fallback,
            } => match self.admit_windows_directory(app, directory, cancel).await {
                Ok(admission) => {
                    counter.outcome = Some(Outcome::Ok);
                    return Ok(admission);
                }
                Err(_) if cancel.load(Ordering::SeqCst) => {
                    counter.outcome = Some(Outcome::Cancelled);
                    return Err(ParakeetError::Unavailable("Transcription cancelled".into()));
                }
                Err(_) => {
                    if let Err(error) = self.onnx.ensure_not_shutdown() {
                        counter.outcome = Some(Outcome::Cancelled);
                        return Err(ParakeetError::Unavailable(error));
                    }
                    self.onnx.latch_pilot_fallback(Outcome::LoadFailed);
                    counter.outcome = Some(Outcome::LoadFailed);
                    fallback
                }
            },
            Choice::Ort { directory, reason } => {
                counter.outcome = reason;
                directory
            }
        };
        self.admit_windows_directory(app, self.ort_directory(model_name, verified)?, cancel)
            .await
    }

    async fn admit_windows_directory(
        &self,
        app: &AppHandle,
        directory: PathBuf,
        cancel: &Arc<AtomicBool>,
    ) -> Result<Admission, ParakeetError> {
        require_running(cancel)?;
        self.onnx
            .ensure_not_shutdown()
            .map_err(ParakeetError::Unavailable)?;
        if let Ok(admitted) = self.onnx.admit(&directory, cancel) {
            return Ok(admitted);
        }
        self.load_onnx_locked(
            app,
            directory.clone(),
            Arc::clone(cancel),
            crate::remote::lifecycle::remote_whisper_cache_handle(),
        )
        .await?;
        self.onnx
            .admit(&directory, cancel)
            .map_err(ParakeetError::Unavailable)
    }

    pub(super) async fn transcribe_windows(
        &self,
        app: &AppHandle,
        model_name: &str,
        audio_path: PathBuf,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<ParakeetResponse, ParakeetError> {
        let cancel = cancel.unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let pilot = own_v3::candidate(app, model_name);
        let mut counter = Counter::for_take(pilot);
        let admitted = async {
            let _gate = Self::lock_local_model_gate_with_cancel(&LOCAL_MODEL_GATE, &cancel).await?;
            self.admit_windows_locked(app, model_name, pilot, &cancel, &mut counter)
                .await
        }
        .await;
        if admitted.is_err() && counter.outcome.is_some() && cancel.load(Ordering::SeqCst) {
            counter.outcome = Some(Outcome::Cancelled);
        }
        let admitted = if pilot == Pilot::Off {
            admitted?
        } else {
            match admitted {
                Ok(admitted) => {
                    crate::parakeet::preload::loaded_after_failure(app, model_name);
                    admitted
                }
                Err(error) => {
                    if !cancel.load(Ordering::SeqCst) {
                        crate::telemetry::capture_model_load_failure(model_name);
                    }
                    return Err(error);
                }
            }
        };
        let started = Instant::now();
        let result = self
            .onnx
            .transcribe_wav(admitted, audio_path, Arc::clone(&cancel))
            .await;
        if let Err(error) = &result {
            if counter.outcome.is_some()
                && (cancel.load(Ordering::SeqCst) || error == "Transcription cancelled")
            {
                counter.outcome = Some(Outcome::Cancelled);
            } else if counter.outcome == Some(Outcome::Ok) {
                counter.outcome = Some(Outcome::InferenceFailed);
            }
        }
        let (output, duration, placement) = result.map_err(ParakeetError::Unavailable)?;
        counter.placement = placement;
        let elapsed = started.elapsed();
        self.last_inference_ms
            .store(elapsed.as_millis() as u64, Ordering::Relaxed);
        if duration > 0.0 {
            counter.rtf = elapsed.as_secs_f64() / f64::from(duration);
        }
        Ok(ParakeetResponse::Transcription {
            text: output.text,
            segments: output
                .words
                .into_iter()
                .map(|word| ParakeetSegment {
                    text: word.text,
                    start: Some(word.start),
                    end: Some(word.end),
                    tokens: None,
                })
                .collect(),
            language: None,
            duration: Some(duration),
        })
    }
}

/// Reloads the selected Parakeet model in the background once dropped, at the
/// end of a Whisper run that left it unloaded.
#[must_use]
pub(crate) struct ReloadAfterWhisper {
    app: AppHandle,
    run: u64,
}

impl Drop for ReloadAfterWhisper {
    fn drop(&mut self) {
        let app = self.app.clone();
        let run = self.run;
        tauri::async_runtime::spawn(async move {
            resident::reload_in_turn(&ENGINE, &WHISPER_RUNS, run, || async {
                app.state::<ParakeetManager>()
                    .reload_after_whisper(&app)
                    .await;
            })
            .await;
        });
    }
}

impl ParakeetManager {
    /// Call at the start of every Whisper run, with `LOCAL_MODEL_GATE` held.
    /// Unloads Parakeet only when it and the Whisper model would not fit in
    /// the available memory together; keep the returned reload until the run ends.
    pub(crate) async fn make_room_for_whisper(
        &self,
        app: &AppHandle,
        model_path: &Path,
    ) -> Option<ReloadAfterWhisper> {
        let run = WHISPER_RUNS.fetch_add(1, Ordering::SeqCst) + 1;
        let whisper_bytes = match app.try_state::<tauri::async_runtime::RwLock<WhisperManager>>() {
            Some(manager) => manager.read().await.catalog_size(model_path),
            None => None,
        };
        let reload = self
            .onnx
            .make_room_for_whisper(whisper_bytes, resident::available_physical_memory())
            .await;
        reload.then(|| ReloadAfterWhisper {
            app: app.clone(),
            run,
        })
    }

    /// [`Self::make_room_for_whisper`] for a blocking thread, never an async task.
    pub(crate) fn make_room_for_whisper_blocking(
        &self,
        app: &AppHandle,
        model_path: &Path,
    ) -> Option<ReloadAfterWhisper> {
        let run = WHISPER_RUNS.fetch_add(1, Ordering::SeqCst) + 1;
        let whisper_bytes = app
            .try_state::<tauri::async_runtime::RwLock<WhisperManager>>()
            .and_then(|manager| manager.blocking_read().catalog_size(model_path));
        let reload = self
            .onnx
            .make_room_for_whisper_blocking(whisper_bytes, resident::available_physical_memory());
        reload.then(|| ReloadAfterWhisper {
            app: app.clone(),
            run,
        })
    }

    /// The same load as a selection preload, for a model a Whisper run unloaded.
    async fn reload_after_whisper(&self, app: &AppHandle) {
        if self.onnx.holds_model() {
            return;
        }
        let Some(model_name) = selected_parakeet(app) else {
            return;
        };
        match self.preload_selected_onnx(app, &model_name).await {
            Ok(PreloadOutcome::Loaded) => log::info!("Parakeet reloaded after a Whisper run"),
            Ok(PreloadOutcome::Superseded) => {}
            Err(error) => log::warn!(
                "Parakeet reload after a Whisper run failed: {}",
                crate::utils::ring_log::redact_all_paths(&error.to_string())
            ),
        }
    }
}

fn selected_parakeet(app: &AppHandle) -> Option<String> {
    let store = app.store("settings").ok()?;
    if store.get("current_model_engine")?.as_str()? != "parakeet" {
        return None;
    }
    store.get("current_model")?.as_str().map(str::to_owned)
}

fn require_running(cancel: &AtomicBool) -> Result<(), ParakeetError> {
    if cancel.load(Ordering::SeqCst) {
        Err(ParakeetError::Unavailable("Transcription cancelled".into()))
    } else {
        Ok(())
    }
}
