use super::process::ParakeetSidecar;
use crate::parakeet::error::ParakeetError;
use std::{future::poll_fn, pin::Pin, task::Poll};
use tauri_plugin_shell::process::CommandEvent;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader};
use tokio::sync::mpsc;

impl ParakeetSidecar {
    pub(super) fn start(command: std::process::Command) -> Result<Self, ParakeetError> {
        let mut child = tokio::process::Command::from(command)
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| ParakeetError::SpawnError(error.to_string()))?;
        let stdout = child.stdout.take().ok_or(ParakeetError::Terminated)?;
        let stderr = child.stderr.take().ok_or(ParakeetError::Terminated)?;
        let (tx, rx) = mpsc::channel(32);
        tokio::spawn(forward(stdout, tx.clone(), CommandEvent::Stdout));
        tokio::spawn(forward(stderr, tx, CommandEvent::Stderr));
        Ok(Self {
            rx,
            child: Some(child),
            loaded_model: None,
        })
    }
}

pub(super) async fn write_while_active(
    writer: &mut (impl AsyncWrite + Unpin),
    payload: &[u8],
    active: impl Fn() -> bool,
) -> Result<bool, ParakeetError> {
    let mut written = 0;
    poll_fn(|cx| {
        while written < payload.len() {
            if !active() {
                return Poll::Ready(if written == 0 {
                    Ok(false)
                } else {
                    Err(ParakeetError::Terminated)
                });
            }
            match std::task::ready!(Pin::new(&mut *writer).poll_write(cx, &payload[written..])) {
                Ok(0) | Err(_) => return Poll::Ready(Err(ParakeetError::Terminated)),
                Ok(n) => written += n,
            }
        }
        Poll::Ready(Ok(true))
    })
    .await
}

async fn forward(
    reader: impl AsyncRead + Unpin,
    tx: mpsc::Sender<CommandEvent>,
    event: fn(Vec<u8>) -> CommandEvent,
) {
    let mut lines = BufReader::new(reader).split(b'\n');
    loop {
        let line = tokio::select! {
            () = tx.closed() => break,
            line = lines.next_segment() => line,
        };
        match line {
            Ok(Some(bytes)) => {
                if tx.send(event(bytes)).await.is_err() {
                    break;
                }
            }
            Ok(None) => break,
            Err(error) => {
                let _ = tx.send(CommandEvent::Error(error.to_string())).await;
                break;
            }
        }
    }
}
