use std::sync::Arc;
use std::time::Duration;

/// Maximum concurrent active TLS HTTP connections per listener.
const MAX_ACTIVE_TLS_CONNECTIONS: usize = 64;
/// Maximum concurrent in-flight peek/handshake tasks per listener.
const MAX_PENDING_HANDSHAKES: usize = 128;
/// Maximum time a TLS client may spend sending HTTP/1 request headers before
/// the connection is closed and its active-connection slot is released.
const DEFAULT_HTTP_HEADER_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) struct PermittedTlsStream {
    inner: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    _permit: tokio::sync::OwnedSemaphorePermit,
    header_timeout: std::pin::Pin<Box<tokio::time::Sleep>>,
    header_crlf_state: u8,
}

impl PermittedTlsStream {
    pub(crate) fn peer_addr(&self) -> Option<std::net::SocketAddr> {
        self.inner.get_ref().0.peer_addr().ok()
    }

    fn advance_header_state(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.header_crlf_state = match (self.header_crlf_state, b) {
                (4, _) => 4,
                (0, b'\r') => 1,
                (1, b'\n') => 2,
                (2, b'\r') => 3,
                (3, b'\n') => 4,
                (_, b'\r') => 1,
                _ => 0,
            };
            if self.header_crlf_state == 4 {
                break;
            }
        }
    }
}

impl tokio::io::AsyncRead for PermittedTlsStream {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        use std::future::Future;
        let before = buf.filled().len();
        match std::pin::Pin::new(&mut self.inner).poll_read(cx, buf) {
            std::task::Poll::Ready(Ok(())) => {
                if self.header_crlf_state < 4 {
                    let newly_read = buf.filled()[before..].to_vec();
                    self.advance_header_state(&newly_read);
                }
                std::task::Poll::Ready(Ok(()))
            }
            std::task::Poll::Ready(Err(err)) => std::task::Poll::Ready(Err(err)),
            std::task::Poll::Pending => {
                if self.header_crlf_state < 4 && self.header_timeout.as_mut().poll(cx).is_ready() {
                    return std::task::Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "HTTP header read timed out",
                    )));
                }
                std::task::Poll::Pending
            }
        }
    }
}

impl tokio::io::AsyncWrite for PermittedTlsStream {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

pub(crate) fn tls_incoming(
    listener: tokio::net::TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
) -> impl futures_util::Stream<Item = std::io::Result<PermittedTlsStream>> {
    tls_incoming_with_timeouts(
        listener,
        acceptor,
        Duration::from_secs(2),
        Duration::from_secs(3),
        DEFAULT_HTTP_HEADER_TIMEOUT,
        MAX_ACTIVE_TLS_CONNECTIONS,
    )
}

pub(crate) fn tls_incoming_with_timeouts(
    listener: tokio::net::TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
    peek_timeout: Duration,
    handshake_timeout: Duration,
    header_timeout: Duration,
    max_active: usize,
) -> impl futures_util::Stream<Item = std::io::Result<PermittedTlsStream>> {
    use futures_util::StreamExt;
    use tokio::io::AsyncWriteExt;
    // A stalled handshake must not serialize other clients or create unbounded tasks.
    const UPGRADE: &[u8] = b"HTTP/1.1 426 Upgrade Required\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":\"tls_required\"}";
    let active_connections = Arc::new(tokio::sync::Semaphore::new(max_active.max(1)));
    futures_util::stream::unfold(listener, |listener| async move {
        let tcp = listener.accept().await;
        if tcp.is_err() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Some((tcp, listener))
    })
    .map(move |tcp| {
        let acceptor = acceptor.clone();
        let active_connections = active_connections.clone();
        async move {
            let (mut tcp, _) = tcp.ok()?;
            let mut first = [0];
            let peeked = tokio::time::timeout(peek_timeout, tcp.peek(&mut first))
                .await
                .ok()?
                .ok()?;
            if peeked == 0 {
                return None;
            }
            if first[0] != 0x16 {
                let _ = tokio::time::timeout(peek_timeout, async {
                    let _ = tcp.write_all(UPGRADE).await;
                    let _ = tcp.shutdown().await;
                })
                .await;
                return None;
            }
            let permit = active_connections.try_acquire_owned().ok()?;
            let inner = tokio::time::timeout(handshake_timeout, acceptor.accept(tcp))
                .await
                .ok()?
                .ok()?;
            Some(Ok(PermittedTlsStream {
                inner,
                _permit: permit,
                header_timeout: Box::pin(tokio::time::sleep(header_timeout)),
                header_crlf_state: 0,
            }))
        }
    })
    .buffer_unordered(MAX_PENDING_HANDSHAKES)
    .filter_map(std::future::ready)
}
