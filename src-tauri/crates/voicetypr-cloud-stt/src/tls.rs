//! One TLS provider for GUI, CLI, and cloud WebSockets.
//!
//! The updater shares reqwest’s AWS-LC provider.

use std::sync::{Arc, Once};

/// Install reqwest's existing provider before any network work. An embedding
/// caller may already have installed another valid provider; preserve it.
pub fn initialize_tls() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

fn client_config(
    provider: Arc<rustls::crypto::CryptoProvider>,
) -> Result<rustls::ClientConfig, rustls::Error> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Pass a complete config to tungstenite so its implicit, panic-prone provider
/// selection is never used. Configuration failures return an error to the
/// caller's normal REST fallback path instead of killing the streaming task.
pub fn websocket_connector() -> Result<tokio_tungstenite::Connector, rustls::Error> {
    initialize_tls();
    let provider = rustls::crypto::CryptoProvider::get_default()
        .cloned()
        .ok_or_else(|| rustls::Error::General("TLS provider unavailable".into()))?;
    Ok(tokio_tungstenite::Connector::Rustls(Arc::new(
        client_config(provider)?,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_provider_returns_configuration_error() {
        let mut provider = rustls::crypto::aws_lc_rs::default_provider();
        provider.cipher_suites.clear();
        assert!(client_config(Arc::new(provider)).is_err());
    }
}
