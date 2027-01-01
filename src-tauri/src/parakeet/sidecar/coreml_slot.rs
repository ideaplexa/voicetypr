use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use tauri::AppHandle;

use super::client::{is_cancelled, ParakeetClient};
use super::process::ParakeetSidecar;
use super::protocol::validate_load_response;
use crate::parakeet::error::ParakeetError;
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CoremlLoadPhase {
    Skipped,
    Loaded(u64),
    Failed,
}

pub(crate) struct EnsuredTranscribeResult {
    pub response: Result<ParakeetResponse, ParakeetError>,
    pub load_phase: CoremlLoadPhase,
    pub inference_ms: u64,
}

impl ParakeetSidecar {
    pub(super) fn has_loaded_model(&self, model_id: &str, model_version: Option<&str>) -> bool {
        self.loaded_model
            .as_ref()
            .is_some_and(|(id, version)| id == model_id && version.as_deref() == model_version)
    }
}

impl ParakeetClient {
    /// Atomically verifies that `load_command`'s model is loaded on the live
    /// sidecar child (loading it if absent, mismatched, or `force_load`), and
    /// immediately executes `transcribe_command` on that exact child without
    /// releasing `self.inner` in between. If `transcribe_command` encounters a
    /// sidecar crash (`Terminated`) while not cancelled, the dead child is
    /// retired in place, reloaded, and retried under the same slot hold.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn send_transcribe_ensuring_loaded<D>(
        &self,
        app: &AppHandle,
        model_name: &str,
        load_command: &ParakeetCommand,
        force_load: bool,
        is_model_downloaded: D,
        transcribe_command: &ParakeetCommand,
        cancel_flag: Option<Arc<AtomicBool>>,
    ) -> EnsuredTranscribeResult
    where
        D: Fn() -> bool,
    {
        self.transcribe_ensuring_loaded_with(
            model_name,
            load_command,
            force_load,
            is_model_downloaded,
            transcribe_command,
            cancel_flag,
            || ParakeetSidecar::spawn(app, &self.binary_name),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn transcribe_ensuring_loaded_with<D, S, SFut>(
        &self,
        model_name: &str,
        load_command: &ParakeetCommand,
        force_load: bool,
        is_model_downloaded: D,
        transcribe_command: &ParakeetCommand,
        cancel_flag: Option<Arc<AtomicBool>>,
        spawn: S,
    ) -> EnsuredTranscribeResult
    where
        D: Fn() -> bool,
        S: Fn() -> SFut,
        SFut: std::future::Future<Output = Result<ParakeetSidecar, ParakeetError>>,
    {
        let (expected_id, expected_version) = match load_command {
            ParakeetCommand::LoadModel {
                model_id,
                model_version,
                ..
            } => (model_id.as_str(), model_version.as_deref()),
            _ => {
                return EnsuredTranscribeResult {
                    response: Err(ParakeetError::SpawnError(
                        "load_command must be LoadModel".to_string(),
                    )),
                    load_phase: CoremlLoadPhase::Failed,
                    inference_ms: 0,
                };
            }
        };

        let admission_cmd = if force_load {
            load_command
        } else {
            transcribe_command
        };
        let mut guard = match self
            .acquire_slot_for(admission_cmd, cancel_flag.as_ref())
            .await
        {
            Ok(guard) => guard,
            Err(err) => {
                return EnsuredTranscribeResult {
                    response: Err(err),
                    load_phase: CoremlLoadPhase::Skipped,
                    inference_ms: 0,
                };
            }
        };

        let mut load_phase = CoremlLoadPhase::Skipped;
        let already_loaded = guard
            .as_ref()
            .is_some_and(|sidecar| sidecar.has_loaded_model(expected_id, expected_version));

        if force_load || !already_loaded {
            if !is_model_downloaded() {
                return EnsuredTranscribeResult {
                    response: Err(ParakeetError::SidecarError {
                        code: "model_not_downloaded".to_string(),
                        message: format!("Parakeet model is not downloaded: {model_name}"),
                    }),
                    load_phase: CoremlLoadPhase::Failed,
                    inference_ms: 0,
                };
            }
            let load_start = Instant::now();
            let (load_res, next_guard) = self
                .run_holding_inner(
                    guard,
                    load_command,
                    cancel_flag.clone(),
                    |_, _| {},
                    &spawn,
                    true,
                    false,
                )
                .await;
            let validated = load_res
                .and_then(|resp| validate_load_response(&resp, expected_id, expected_version));
            match (validated, next_guard) {
                (Ok(()), Some(next_guard)) => {
                    guard = next_guard;
                    load_phase = CoremlLoadPhase::Loaded(load_start.elapsed().as_millis() as u64);
                }
                (Err(err), _) => {
                    return EnsuredTranscribeResult {
                        response: Err(err),
                        load_phase: CoremlLoadPhase::Failed,
                        inference_ms: 0,
                    };
                }
                (Ok(()), None) => {
                    return EnsuredTranscribeResult {
                        response: Err(ParakeetError::Terminated),
                        load_phase: CoremlLoadPhase::Failed,
                        inference_ms: 0,
                    };
                }
            }
        }

        // First transcription attempt on the guaranteed-loaded child, keeping
        // the slot across an unexpected Terminated so we can reload and retry
        // once without releasing `self.inner`.
        let inference_start = Instant::now();
        let (first_res, retry_guard) = self
            .run_holding_inner(
                guard,
                transcribe_command,
                cancel_flag.clone(),
                |_, _| {},
                &spawn,
                false,
                true,
            )
            .await;

        let should_retry = matches!(first_res, Err(ParakeetError::Terminated))
            && !is_cancelled(cancel_flag.as_ref());
        if !should_retry {
            return EnsuredTranscribeResult {
                response: first_res,
                load_phase,
                inference_ms: inference_start.elapsed().as_millis() as u64,
            };
        }

        let Some(guard) = retry_guard else {
            return EnsuredTranscribeResult {
                response: first_res,
                load_phase,
                inference_ms: inference_start.elapsed().as_millis() as u64,
            };
        };
        if !is_model_downloaded() {
            return EnsuredTranscribeResult {
                response: Err(ParakeetError::SidecarError {
                    code: "model_not_downloaded".to_string(),
                    message: format!("Parakeet model is not downloaded: {model_name}"),
                }),
                load_phase: CoremlLoadPhase::Failed,
                inference_ms: 0,
            };
        }
        let load_start = Instant::now();
        let (reload_res, next_guard) = self
            .run_holding_inner(
                guard,
                load_command,
                cancel_flag.clone(),
                |_, _| {},
                &spawn,
                true,
                false,
            )
            .await;
        let validated = reload_res
            .and_then(|resp| validate_load_response(&resp, expected_id, expected_version));
        let guard = match (validated, next_guard) {
            (Ok(()), Some(next_guard)) => {
                load_phase = CoremlLoadPhase::Loaded(load_start.elapsed().as_millis() as u64);
                next_guard
            }
            (Err(err), _) => {
                return EnsuredTranscribeResult {
                    response: Err(err),
                    load_phase: CoremlLoadPhase::Failed,
                    inference_ms: 0,
                };
            }
            (Ok(()), None) => {
                return EnsuredTranscribeResult {
                    response: Err(ParakeetError::Terminated),
                    load_phase: CoremlLoadPhase::Failed,
                    inference_ms: 0,
                };
            }
        };

        let retry_inference_start = Instant::now();
        let (retry_res, _) = self
            .run_holding_inner(
                guard,
                transcribe_command,
                cancel_flag,
                |_, _| {},
                &spawn,
                false,
                false,
            )
            .await;
        EnsuredTranscribeResult {
            response: retry_res,
            load_phase,
            inference_ms: retry_inference_start.elapsed().as_millis() as u64,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;
    use std::time::Duration;

    use super::CoremlLoadPhase;
    use crate::parakeet::error::ParakeetError;
    use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};
    use crate::parakeet::sidecar::{ParakeetClient, ParakeetSidecar, SlotRun};

    fn spawn_fake_stateful_sidecar(
        crash_first_transcribe_marker: Option<&Path>,
    ) -> Result<ParakeetSidecar, ParakeetError> {
        let script = r#"
loaded=""
while IFS= read -r line; do
  case "$line" in
    *'"type":"load_model"'*)
      loaded="cohere-transcribe-03-2026-nano-2b-8bit"
      printf '{"type":"status","loadedModel":"cohere-transcribe-03-2026-nano-2b-8bit","modelVersion":"nano-2b-8bit"}\n'
      ;;
    *'"type":"unload_model"'*)
      loaded=""
      printf '{"type":"status","loadedModel":null,"modelVersion":null}\n'
      ;;
    *'"type":"transcribe"'*)
      if [ -n "$CRASH_ONCE_FILE" ] && [ ! -f "$CRASH_ONCE_FILE" ]; then
        : > "$CRASH_ONCE_FILE"
        exit 1
      fi
      if [ -z "$loaded" ]; then
        printf '{"type":"error","code":"model_not_loaded","message":"No model loaded"}\n'
      else
        printf '{"type":"transcription","text":"hello atomic","segments":[],"language":"en","duration":0.5}\n'
      fi
      ;;
    *'"type":"status"'*)
      if [ -n "$loaded" ]; then
        printf '{"type":"status","loadedModel":"%s","modelVersion":"nano-2b-8bit"}\n' "$loaded"
      else
        printf '{"type":"status","loadedModel":null,"modelVersion":null}\n'
      fi
      ;;
  esac
done
"#;
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.arg("-c")
            .arg(script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(marker) = crash_first_transcribe_marker {
            cmd.env("CRASH_ONCE_FILE", marker);
        }
        ParakeetSidecar::start(cmd)
    }

    fn test_nano_load_cmd() -> ParakeetCommand {
        ParakeetCommand::LoadModel {
            model_id: "cohere-transcribe-03-2026-nano-2b-8bit".to_string(),
            model_version: Some("nano-2b-8bit".to_string()),
            force_download: Some(false),
            local_path: None,
            cache_dir: None,
            precision: "bf16".to_string(),
            attention: "local".to_string(),
            local_attention_context: 256,
            chunk_duration: Some(120.0),
            overlap_duration: Some(15.0),
            eager_unload: Some(false),
        }
    }

    fn test_nano_transcribe_cmd() -> ParakeetCommand {
        ParakeetCommand::Transcribe {
            audio_path: "/tmp/unused.wav".to_string(),
            model_id: Some("cohere-transcribe-03-2026-nano-2b-8bit".to_string()),
            model_version: Some("nano-2b-8bit".to_string()),
            language: Some("en".to_string()),
            translate_to_english: false,
            low_speech_probability: false,
            clean_mode: None,
            personal_vocabulary: None,
            custom_vocabulary: None,
        }
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[tokio::test]
    async fn speculative_transcribe_requires_an_idle_child_holding_the_exact_model() {
        let client = ParakeetClient::new("unused");
        let command = test_nano_transcribe_cmd();
        let send = || client.send_when_free(&command, Duration::ZERO, || true);
        assert!(matches!(send().await, SlotRun::NoChild));
        let guard = client.inner.write().await;
        assert!(matches!(send().await, SlotRun::Busy));
        drop(guard);
        let first = client
            .transcribe_ensuring_loaded_with(
                "cohere-nano-8bit",
                &test_nano_load_cmd(),
                false,
                || true,
                &command,
                None,
                || async { spawn_fake_stateful_sidecar(None) },
            )
            .await;
        assert!(first.response.is_ok());
        let mut wrong = test_nano_transcribe_cmd();
        if let ParakeetCommand::Transcribe { model_version, .. } = &mut wrong {
            *model_version = Some("other".into());
        }
        assert!(matches!(
            client.send_when_free(&wrong, Duration::ZERO, || true).await,
            SlotRun::Closed
        ));
        assert!(matches!(
            send().await,
            SlotRun::Ran(Ok(ParakeetResponse::Transcription { .. }))
        ));
    }

    #[tokio::test]
    async fn transcribe_ensuring_loaded_tracks_child_state_across_unload_and_respawn() {
        let client = ParakeetClient::new("unused");
        let load_cmd = test_nano_load_cmd();
        let transcribe_cmd = test_nano_transcribe_cmd();

        // Cold child: loads and transcribes in one atomic slot hold.
        let first = client
            .transcribe_ensuring_loaded_with(
                "cohere-nano-8bit",
                &load_cmd,
                false,
                || true,
                &transcribe_cmd,
                None,
                || async { spawn_fake_stateful_sidecar(None) },
            )
            .await;
        assert!(matches!(first.load_phase, CoremlLoadPhase::Loaded(_)));
        assert!(matches!(
            first.response,
            Ok(ParakeetResponse::Transcription { ref text, .. }) if text == "hello atomic"
        ));

        // Second call on the same live child skips LoadModel.
        let second = client
            .transcribe_ensuring_loaded_with(
                "cohere-nano-8bit",
                &load_cmd,
                false,
                || true,
                &transcribe_cmd,
                None,
                || async { spawn_fake_stateful_sidecar(None) },
            )
            .await;
        assert_eq!(second.load_phase, CoremlLoadPhase::Skipped);
        assert!(matches!(
            second.response,
            Ok(ParakeetResponse::Transcription { ref text, .. }) if text == "hello atomic"
        ));

        // UnloadModel clears sidecar.loaded_model on the live child; next call reloads.
        assert!(client.has_idle_model());
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let cold = || {
            client.needs_recording_load("cohere-transcribe-03-2026-nano-2b-8bit", "nano-2b-8bit")
        };
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        assert!(!cold());
        {
            let _lease = client.inner.write().await;
            assert!(!client.has_idle_model(), "a live stream owns the slot");
        }
        let unloaded = client
            .send_when_free(&ParakeetCommand::UnloadModel {}, Duration::ZERO, || true)
            .await;
        assert!(matches!(unloaded, SlotRun::Ran(Ok(_))));
        assert!(!client.has_idle_model(), "an empty child is not a model");
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        assert!(cold(), "the next recording must reload this model");

        let third = client
            .transcribe_ensuring_loaded_with(
                "cohere-nano-8bit",
                &load_cmd,
                false,
                || true,
                &transcribe_cmd,
                None,
                || async { spawn_fake_stateful_sidecar(None) },
            )
            .await;
        assert!(matches!(third.load_phase, CoremlLoadPhase::Loaded(_)));
        assert!(matches!(
            third.response,
            Ok(ParakeetResponse::Transcription { ref text, .. }) if text == "hello atomic"
        ));

        // Retiring the child destroys loaded_model with the child; next call reloads.
        ParakeetClient::clear_sidecar(&mut *client.inner.write().await);
        let fourth = client
            .transcribe_ensuring_loaded_with(
                "cohere-nano-8bit",
                &load_cmd,
                false,
                || true,
                &transcribe_cmd,
                None,
                || async { spawn_fake_stateful_sidecar(None) },
            )
            .await;
        assert!(matches!(fourth.load_phase, CoremlLoadPhase::Loaded(_)));
        assert!(matches!(
            fourth.response,
            Ok(ParakeetResponse::Transcription { ref text, .. }) if text == "hello atomic"
        ));
        client.shutdown().await;
    }

    #[tokio::test]
    async fn transcribe_ensuring_loaded_reloads_before_retrying_after_mid_transcribe_crash() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("crashed-once");
        let client = ParakeetClient::new("unused");
        let load_cmd = test_nano_load_cmd();
        let transcribe_cmd = test_nano_transcribe_cmd();

        // Preload on child #1.
        let loaded = client
            .send_holding_slot(
                &load_cmd,
                None,
                |_, _| {},
                || {
                    let marker = marker.clone();
                    async move { spawn_fake_stateful_sidecar(Some(&marker)) }
                },
            )
            .await;
        assert!(loaded.is_ok());

        // Child #1 crashes on transcribe; retry must reload on child #2 before transcribing.
        let outcome = client
            .transcribe_ensuring_loaded_with(
                "cohere-nano-8bit",
                &load_cmd,
                false,
                || true,
                &transcribe_cmd,
                None,
                || {
                    let marker = marker.clone();
                    async move { spawn_fake_stateful_sidecar(Some(&marker)) }
                },
            )
            .await;
        assert!(matches!(outcome.load_phase, CoremlLoadPhase::Loaded(_)));
        assert!(matches!(
            outcome.response,
            Ok(ParakeetResponse::Transcription { ref text, .. }) if text == "hello atomic"
        ));
        client.shutdown().await;
    }
}
