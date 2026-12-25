//! One TLS provider for GUI, CLI, and cloud WebSockets.
//!
//! The updater shares reqwest’s AWS-LC provider.
pub(crate) mod sharing;

pub use voicetypr_cloud_stt::tls::initialize_tls;
#[cfg(test)]
pub(crate) use voicetypr_cloud_stt::tls::websocket_connector;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn websocket_tls_initializes_in_a_fresh_process() {
        const CHILD: &str = "VOICETYPR_TLS_REGRESSION_CHILD";
        if std::env::var_os(CHILD).is_none() {
            // Rustls's global provider cannot be reset. A fresh process prevents
            // an unrelated HTTP/updater test from hiding this regression.
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tls::tests::websocket_tls_initializes_in_a_fresh_process",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        assert!(rustls::crypto::CryptoProvider::get_default().is_none());
        initialize_tls();
        let first = rustls::crypto::CryptoProvider::get_default().unwrap();
        initialize_tls();
        assert!(Arc::ptr_eq(
            first,
            rustls::crypto::CryptoProvider::get_default().unwrap()
        ));
        // This is the exact implicit builder tungstenite used before the fix.
        // With ring + AWS-LC and no startup initialization it panics.
        let _ = rustls::ClientConfig::builder();
        let tokio_tungstenite::Connector::Rustls(config) = websocket_connector().unwrap() else {
            panic!("WebSockets must use TLS");
        };
        assert!(!config.crypto_provider().cipher_suites.is_empty());
        assert!(reqwest::Client::builder().build().is_ok());
    }
}
