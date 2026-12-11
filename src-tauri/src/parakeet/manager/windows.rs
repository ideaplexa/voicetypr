use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tauri::AppHandle;

use super::{ParakeetManager, ParakeetTranscriptionOptions};
use crate::parakeet::error::ParakeetError;
use crate::parakeet::messages::{ParakeetResponse, ParakeetSegment};
use crate::parakeet::onnx::own_v3::{
    self, BiasList, BiasReport, Outcome, Pilot, Placement, WindowsPilot,
};
use crate::parakeet::onnx::{session::Admission, LOCAL_MODEL_GATE};
use crate::whisper::cache::TranscriberCache;

type RemoteCache = Option<Arc<Mutex<TranscriberCache>>>;

#[derive(Default)]
struct Counter {
    outcome: Option<Outcome>,
    placement: Placement,
    bias: BiasReport,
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
            own_v3::report(outcome, self.rtf, self.placement, self.bias);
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
        options: ParakeetTranscriptionOptions,
    ) -> Result<ParakeetResponse, ParakeetError> {
        use crate::commands::dictation_telemetry::{stage_since, Stage};
        let take_generation = options.take_generation;
        let cancel = options
            .cancel_flag
            .clone()
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let pilot = own_v3::candidate(app, model_name);
        let vocabulary = BiasList::for_take(
            own_v3::bias_enabled(app),
            pilot,
            options.language.as_deref(),
            &options.custom_vocabulary,
        )
        .map(Arc::new);
        let mut counter = Counter::for_take(pilot);
        let admission_started = Instant::now();
        let admitted = async {
            let _gate = Self::lock_local_model_gate_with_cancel(&LOCAL_MODEL_GATE, &cancel).await?;
            self.admit_windows_locked(app, model_name, pilot, &cancel, &mut counter)
                .await
        }
        .await;
        if let Some(generation) = take_generation.filter(|_| pilot != Pilot::Off) {
            stage_since(generation, Stage::EngineLoad, admission_started);
        }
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
            .transcribe_wav(admitted, audio_path, Arc::clone(&cancel), vocabulary)
            .await;
        if let Some(generation) = take_generation {
            stage_since(generation, Stage::Inference, started);
        }
        if let Err(error) = &result {
            if counter.outcome.is_some()
                && (cancel.load(Ordering::SeqCst) || error == "Transcription cancelled")
            {
                counter.outcome = Some(Outcome::Cancelled);
            } else if counter.outcome == Some(Outcome::Ok) {
                counter.outcome = Some(Outcome::InferenceFailed);
            }
        }
        let (output, duration, (placement, bias)) = result.map_err(ParakeetError::Unavailable)?;
        counter.placement = placement;
        counter.bias = bias;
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

fn require_running(cancel: &AtomicBool) -> Result<(), ParakeetError> {
    if cancel.load(Ordering::SeqCst) {
        Err(ParakeetError::Unavailable("Transcription cancelled".into()))
    } else {
        Ok(())
    }
}
