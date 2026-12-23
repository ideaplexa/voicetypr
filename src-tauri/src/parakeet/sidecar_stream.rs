use super::client::{cancelled_error, ParakeetClient};
use super::coverage::{StreamCoverage, StreamEnd};
use super::process::ParakeetSidecar;
use super::protocol::{encode_i16_le_base64, response_from_command_event};
use super::stream_types::{
    finalize_terminal_command_sequence, ParakeetStreamHandle, ParakeetStreamOpenRequest,
    ParakeetStreamPartial, StreamActive, StreamTerminalControl, StreamWarmAck,
    STREAM_INACTIVITY_TIMEOUT, STREAM_OPEN_TIMEOUT, STREAM_PREVIEW_CHUNK_CHANNEL_CAPACITY,
    STREAM_TERMINAL_CONTROL_CHANNEL_CAPACITY,
};
use crate::parakeet::error::ParakeetError;
use crate::parakeet::messages::{ParakeetCommand, ParakeetResponse};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

impl ParakeetClient {
    pub async fn open_stream<F>(
        &self,
        request: ParakeetStreamOpenRequest,
        partial_callback: F,
    ) -> Result<ParakeetStreamHandle, ParakeetError>
    where
        F: FnMut(ParakeetStreamPartial) + Send + 'static,
    {
        let binary_name = self.binary_name.clone();
        let ParakeetStreamOpenRequest {
            app,
            model_id,
            model_version,
            language,
            sample_rate,
            channels,
            engine,
            chunk_ms,
            config,
            warm,
            active,
        } = request;
        let command = ParakeetCommand::StartStream {
            model_id,
            model_version,
            language,
            sample_rate,
            channels,
            engine,
            chunk_ms,
            config,
            warm,
        };
        self.open_stream_with(command, active, partial_callback, async move {
            ParakeetSidecar::spawn(&app, &binary_name).await
        })
        .await
    }

    pub(super) async fn open_stream_with(
        &self,
        start_command: ParakeetCommand,
        active: Option<StreamActive>,
        mut partial_callback: impl FnMut(ParakeetStreamPartial) + Send + 'static,
        spawn: impl std::future::Future<Output = Result<ParakeetSidecar, ParakeetError>>
            + Send
            + 'static,
    ) -> Result<ParakeetStreamHandle, ParakeetError> {
        let inner = self.inner.clone();
        let (chunk_tx, mut chunk_rx) =
            tokio::sync::mpsc::channel::<Vec<i16>>(STREAM_PREVIEW_CHUNK_CHANNEL_CAPACITY);
        let (terminal_tx, mut terminal_rx) =
            tokio::sync::mpsc::channel(STREAM_TERMINAL_CONTROL_CHANNEL_CAPACITY);
        let (warm_tx, mut warm_rx) =
            tokio::sync::mpsc::channel::<StreamWarmAck>(STREAM_TERMINAL_CONTROL_CHANNEL_CAPACITY);
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (final_tx, final_rx) = tokio::sync::oneshot::channel();
        let open_aborted = Arc::new(AtomicBool::new(false));
        let stream_finalizing = Arc::new(AtomicBool::new(false));
        let task_finalizing = stream_finalizing.clone();
        let task_open_aborted = open_aborted.clone();
        let opening_take = active.clone();

        tauri::async_runtime::spawn(async move {
            let mut ready_tx = Some(ready_tx);
            let mut final_tx = Some(final_tx);
            let mut guard = inner.write().await;
            let still_active = || active.as_ref().is_none_or(|check| check());
            if task_open_aborted.load(Ordering::Relaxed) || !still_active() {
                return;
            }
            if guard.is_none() {
                match spawn.await {
                    Ok(sidecar) => {
                        guard.replace(sidecar);
                    }
                    Err(error) => {
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(Err(error));
                        }
                        if let Some(tx) = final_tx.take() {
                            let _ = tx.send(Err(ParakeetError::Terminated));
                        }
                        return;
                    }
                }
            }

            let Some(sidecar) = guard.as_mut() else {
                if let Some(tx) = ready_tx.take() {
                    let _ = tx.send(Err(ParakeetError::Terminated));
                }
                if let Some(tx) = final_tx.take() {
                    let _ = tx.send(Err(ParakeetError::Terminated));
                }
                return;
            };

            if task_open_aborted.load(Ordering::Relaxed) || !still_active() {
                return;
            }
            if let Err(error) = sidecar.write_stream_commands(&[start_command]).await {
                Self::clear_sidecar(&mut guard);
                if let Some(tx) = ready_tx.take() {
                    let _ = tx.send(Err(error));
                }
                if let Some(tx) = final_tx.take() {
                    let _ = tx.send(Err(ParakeetError::Terminated));
                }
                return;
            }

            let open_deadline = tokio::time::sleep(STREAM_OPEN_TIMEOUT);
            tokio::pin!(open_deadline);
            loop {
                tokio::select! {
                    response = sidecar.next_protocol_response() => {
                        match response {
                            Ok(ParakeetResponse::StreamStarted { language_applied }) => {
                                if let Some(tx) = ready_tx.take() {
                                    let _ = tx.send(Ok(language_applied));
                                }
                                break;
                            }
                            Ok(ParakeetResponse::StreamPartial {
                                text,
                                is_confirmed,
                                confidence,
                            }) if active.is_none() => {
                                partial_callback(ParakeetStreamPartial {
                                    text,
                                    is_confirmed,
                                    confidence,
                                });
                            }
                            Ok(ParakeetResponse::Error { code, message, .. }) => {
                                if let Some(tx) = ready_tx.take() {
                                    let _ = tx.send(Err(ParakeetError::SidecarError {
                                        code: code.clone(),
                                        message: message.clone(),
                                    }));
                                }
                                let decline = code == "stream_preview_unavailable";
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(ParakeetError::SidecarError { code, message }));
                                }
                                // A capability decline answers the open request without
                                // invalidating the loaded model or the batch sidecar.
                                if !decline {
                                    let _ = sidecar;
                                    Self::clear_sidecar(&mut guard);
                                }
                                return;
                            }
                            Ok(_) => {}
                            Err(error) => {
                                if let Some(tx) = ready_tx.take() {
                                    let _ = tx.send(Err(error));
                                }
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(ParakeetError::Terminated));
                                }
                                let _ = sidecar;
                                Self::clear_sidecar(&mut guard);
                                return;
                            }
                        }
                    }
                    _ = &mut open_deadline => {
                        let operation = "start_stream".to_string();
                        if let Some(tx) = ready_tx.take() {
                            let _ = tx.send(Err(ParakeetError::Timeout {
                                operation: operation.clone(),
                                timeout_secs: STREAM_OPEN_TIMEOUT.as_secs(),
                            }));
                        }
                        if let Some(tx) = final_tx.take() {
                            let _ = tx.send(Err(ParakeetError::Timeout {
                                operation,
                                timeout_secs: STREAM_OPEN_TIMEOUT.as_secs(),
                            }));
                        }
                        let _ = sidecar;
                        Self::clear_sidecar(&mut guard);
                        return;
                    }
                }
            }

            let mut accept_preview_chunks = true;
            let mut clear_after_exit = false;
            // Acks wait in request order; the sidecar answers each in order.
            let mut warm_acks = std::collections::VecDeque::<StreamWarmAck>::new();
            let mut warm_open = true;
            'stream: loop {
                tokio::select! {
                    biased;

                    terminal = terminal_rx.recv() => {
                        match terminal {
                            Some(StreamTerminalControl::Finalize) => {
                                accept_preview_chunks = false;
                                chunk_rx.close();
                                let commands = finalize_terminal_command_sequence(&mut chunk_rx);
                                if let Err(error) = sidecar.write_stream_commands(&commands).await {
                                    if let Some(tx) = final_tx.take() {
                                        let _ = tx.send(Err(error));
                                    }
                                    clear_after_exit = true;
                                    break 'stream;
                                }
                            }
                            Some(StreamTerminalControl::Cancel) => {
                                chunk_rx.close();
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(ParakeetError::SidecarError {
                                        code: "cancelled".to_string(),
                                        message: "Stream cancelled".to_string(),
                                    }));
                                }
                                clear_after_exit = true;
                                break;
                            }
                            None => {
                                chunk_rx.close();
                                clear_after_exit = true;
                                break;
                            }
                        }
                    }
                    ack = warm_rx.recv(), if warm_open => {
                        let Some(ack) = ack else {
                            warm_open = false;
                            continue;
                        };
                        // Never start a warm once the stop is under way.
                        if !accept_preview_chunks || !still_active() {
                            let _ = ack.send(None);
                            continue;
                        }
                        match sidecar.write_warm(&ParakeetCommand::StreamWarm {}, || {
                            !task_finalizing.load(Ordering::SeqCst) && still_active()
                        }).await {
                            Ok(true) => warm_acks.push_back(ack),
                            Ok(false) => { let _ = ack.send(None); }
                            Err(error) => {
                                let _ = ack.send(None);
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(error));
                                }
                                clear_after_exit = true;
                                break;
                            }
                        }
                    }
                    chunk = chunk_rx.recv(), if accept_preview_chunks => {
                        let Some(samples) = chunk else {
                            clear_after_exit = true;
                            break;
                        };
                        let command = ParakeetCommand::AudioChunk {
                            pcm_b64: encode_i16_le_base64(&samples),
                        };
                        if let Err(error) = sidecar.write_stream_commands(&[command]).await {
                            if let Some(tx) = final_tx.take() {
                                let _ = tx.send(Err(error));
                            }
                            clear_after_exit = true;
                            break;
                        }
                    }
                    event = sidecar.rx.recv() => {
                        let Some(event) = event else {
                            if let Some(tx) = final_tx.take() {
                                let _ = tx.send(Err(ParakeetError::Terminated));
                            }
                            clear_after_exit = true;
                            break;
                        };
                        match response_from_command_event(event) {
                            Ok(Some(ParakeetResponse::StreamPartial { text, is_confirmed, confidence }))
                                if active.is_none() || (!task_finalizing.load(Ordering::SeqCst) && still_active()) => {
                                partial_callback(ParakeetStreamPartial { text, is_confirmed, confidence });
                            }
                            Ok(Some(ParakeetResponse::StreamWarmed { ran, ms })) => {
                                if let Some(ack) = warm_acks.pop_front() {
                                    let _ = ack.send(ran.then_some(ms));
                                }
                            }
                            Ok(Some(ParakeetResponse::StreamFinal { text, final_drained })) => {
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Ok(StreamEnd {
                                        text,
                                        final_drained: !accept_preview_chunks && final_drained,
                                    }));
                                }
                                break;
                            }
                            Ok(Some(ParakeetResponse::StreamCancelled {})) => {
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(ParakeetError::SidecarError {
                                        code: "cancelled".to_string(),
                                        message: "Stream cancelled".to_string(),
                                    }));
                                }
                                break;
                            }
                            Ok(Some(ParakeetResponse::Error { code, message, .. })) => {
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(ParakeetError::SidecarError { code, message }));
                                }
                                clear_after_exit = true;
                                break;
                            }
                            Ok(Some(_)) | Ok(None) => {}
                            Err(error) => {
                                if let Some(tx) = final_tx.take() {
                                    let _ = tx.send(Err(error));
                                }
                                clear_after_exit = true;
                                break;
                            }
                        }
                    }
                    _ = tokio::time::sleep(STREAM_INACTIVITY_TIMEOUT) => {
                        if let Some(tx) = final_tx.take() {
                            let _ = tx.send(Err(ParakeetError::Timeout {
                                operation: "stream_session".to_string(),
                                timeout_secs: STREAM_INACTIVITY_TIMEOUT.as_secs(),
                            }));
                        }
                        clear_after_exit = true;
                        break;
                    }
                }
            }
            if clear_after_exit {
                let _ = sidecar;
                Self::clear_sidecar(&mut guard);
            }
        });

        match tokio::time::timeout(STREAM_OPEN_TIMEOUT, ready_rx).await {
            Err(_) => {
                open_aborted.store(true, Ordering::Relaxed);
                Err(ParakeetError::Timeout {
                    operation: "start_stream".to_string(),
                    timeout_secs: STREAM_OPEN_TIMEOUT.as_secs(),
                })
            }
            Ok(ready) => match ready {
                Ok(Ok(language_applied)) => {
                    let handle = ParakeetStreamHandle {
                        coverage: StreamCoverage {
                            language_applied,
                            ..Default::default()
                        },
                        chunk_tx,
                        terminal_tx,
                        warm_tx,
                        stream_finalizing,
                        final_rx: tokio::sync::Mutex::new(Some(final_rx)),
                    };
                    if opening_take.is_some_and(|active| !active()) {
                        tauri::async_runtime::spawn(async move {
                            let _ = handle.finalize().await;
                        });
                        return Err(cancelled_error());
                    }
                    Ok(handle)
                }
                Ok(Err(error)) => Err(error),
                Err(_) => Err(ParakeetError::Terminated),
            },
        }
    }

    pub async fn shutdown(&self) {
        if let Some(sidecar) = self.inner.write().await.take() {
            sidecar.kill();
        }
    }
}
