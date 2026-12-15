use std::{sync::Arc, time::Duration};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use warp::http::StatusCode;

#[derive(Clone)]
pub struct UploadLimits {
    pub budget: Arc<Semaphore>,
    pub deadline: Option<Duration>,
}

impl Default for UploadLimits {
    fn default() -> Self {
        Self {
            budget: Arc::new(Semaphore::new(256 * 1024 * 1024)),
            deadline: None,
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
        let deadline = self
            .deadline
            .unwrap_or_else(|| Duration::from_secs_f64((length as f64 / 262144.).max(30.)));
        tokio::time::timeout(deadline, async move {
            futures_util::pin_mut!(stream);
            let mut data = bytes::BytesMut::with_capacity(length as usize);
            while let Some(chunk) = stream.next().await {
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
