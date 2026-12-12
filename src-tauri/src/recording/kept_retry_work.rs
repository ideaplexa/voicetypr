use super::*;
use crate::commands::recording_runtime::RecordingRuntime;
use std::sync::Arc;

pub(super) async fn run<R: RecordingRuntime>(
    app: &AppHandle<R>,
    lease: &Lease,
    generation: u64,
    engine: Option<String>,
    attempted: &mut Option<RetrySelection>,
) -> Result<Delivered, RetryError> {
    #[cfg(test)]
    if let Some(io) = app.try_state::<super::lifecycle_tests::DeliveryIo>() {
        let (text, saved) = delivery::previous(app, lease)
            .await?
            .unwrap_or_else(|| (Arc::new(io.recognize()), false));
        return delivery::finish(app, lease, text, saved, io.paste).await;
    }
    #[cfg(test)]
    if let Some(work) = app.try_state::<super::lifecycle_tests::Work>() {
        *attempted = Some(work.selection.clone());
        work.handed
            .lock()
            .unwrap()
            .push(std::fs::read(lease.file.path()).unwrap_or_default());
        return cancellable_retry(lease.cancelled.clone(), async {
            work.started.notify_one();
            work.finish.notified().await;
            work.result.lock().unwrap().take().unwrap()
        })
        .await
        .map(|_| Delivered::Posted);
    }
    let setup = || RetryError::Delivery(DeliveryIssue::Settings);
    let native = R::native(app).ok_or_else(setup)?;
    let settings = cancellable_retry(
        lease.cancelled.clone(),
        crate::commands::settings::get_settings(native.clone()),
    )
    .await
    .map_err(|error| {
        if error == RetryError::Cancelled {
            error
        } else {
            setup()
        }
    })?;
    let paste = settings.auto_paste_transcription;
    let (text, saved) = match delivery::previous(app, lease).await? {
        Some(previous) => previous,
        None => {
            let text = cancellable_retry(
                lease.cancelled.clone(),
                retry_inner(native, lease, generation, engine, settings, attempted),
            )
            .await?;
            (Arc::new(text), false)
        }
    };
    delivery::finish(app, lease, text, saved, paste).await
}
