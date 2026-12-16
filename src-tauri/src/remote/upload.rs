use std::{sync::Arc, time::Duration};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use warp::http::StatusCode;

/// Global concurrent buffered upload budget matching the 512 MiB per-request
/// header ceiling so an idle host accepts full-size uploads while capping total
/// concurrent RAM across multiple clients.
pub(super) const DEFAULT_UPLOAD_BUDGET_BYTES: usize = 512 * 1024 * 1024;
/// Evict silent/stalled upload bodies promptly rather than holding budget for
/// the full transfer deadline.
const DEFAULT_IDLE_CHUNK_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_TOTAL_UPLOAD_DEADLINE: Duration = Duration::from_secs(600);

#[derive(Clone)]
pub struct UploadLimits {
    pub budget: Arc<Semaphore>,
    pub deadline: Option<Duration>,
    pub idle_timeout: Option<Duration>,
}

impl Default for UploadLimits {
    fn default() -> Self {
        Self {
            budget: Arc::new(Semaphore::new(DEFAULT_UPLOAD_BUDGET_BYTES)),
            deadline: None,
            idle_timeout: None,
        }
    }
}

impl UploadLimits {
    // Warp 0.3 keeps body() private. Stream into a bounded buffer and reject
    // inconsistent framing even if the body exceeds the declared length.
    pub(super) async fn read(
        &self,
        length: u32,
        stream: impl futures_util::Stream<Item = Result<impl bytes::Buf, warp::Error>>,
    ) -> Result<(bytes::Bytes, OwnedSemaphorePermit), StatusCode> {
        use futures_util::StreamExt;
        let budget = self
            .budget
            .clone()
            .try_acquire_many_owned(length.max(1))
            .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
        let deadline = self.deadline.unwrap_or_else(|| {
            Duration::from_secs_f64((length as f64 / (1024.0 * 1024.0)).max(30.0))
                .min(MAX_TOTAL_UPLOAD_DEADLINE)
        });
        let idle_timeout = self
            .idle_timeout
            .unwrap_or(DEFAULT_IDLE_CHUNK_TIMEOUT)
            .min(deadline);
        tokio::time::timeout(deadline, async move {
            futures_util::pin_mut!(stream);
            // Grow incrementally so declaring a large Content-Length and sending
            // zero bytes never pre-allocates hundreds of megabytes up front.
            let mut data = bytes::BytesMut::with_capacity((length as usize).min(64 * 1024));
            loop {
                let next = tokio::time::timeout(idle_timeout, stream.next())
                    .await
                    .map_err(|_| StatusCode::REQUEST_TIMEOUT)?;
                let Some(chunk) = next else {
                    break;
                };
                let chunk = chunk.map_err(|_| StatusCode::BAD_REQUEST)?;
                if chunk.remaining() > length as usize - data.len() {
                    return Err(StatusCode::PAYLOAD_TOO_LARGE);
                }
                bytes::BufMut::put(&mut data, chunk);
            }
            if data.len() != length as usize {
                return Err(StatusCode::BAD_REQUEST);
            }
            Ok((data.freeze(), budget))
        })
        .await
        .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
    }
}
