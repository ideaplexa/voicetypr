//! LAN identity and certificate pinning. Only the handshake-only probe can
//! construct a verifier without a pin. No HTTP client receives that config.
use base64::{engine::general_purpose::STANDARD, Engine};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider},
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    DigitallySignedStruct, Error, SignatureScheme,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use subtle::ConstantTimeEq;

const ITEM: &str = "remote_sharing_tls_identity_v1";

#[derive(serde::Serialize, serde::Deserialize)]
struct Identity {
    key_pkcs8_b64: String,
    cert_der_b64: String,
}

fn provider() -> Arc<CryptoProvider> {
    super::initialize_tls();
    CryptoProvider::get_default()
        .expect("TLS initialized")
        .clone()
}

pub(crate) fn identity<R: tauri::Runtime>(
    app: Option<&tauri::AppHandle<R>>,
) -> Result<(tokio_rustls::TlsAcceptor, String), String> {
    let machine = crate::remote::discovery::sharing_machine_id()?;
    match app {
        Some(app) => load(
            &machine,
            crate::secure_store::secure_get(app, ITEM)?,
            |value| {
                if crate::secure_store::secure_compare_and_set(app, ITEM, None, Some(value))? {
                    Ok(())
                } else {
                    Err("Sharing identity changed. Try again.".into())
                }
            },
        ),
        #[cfg(test)]
        None => load(&machine, None, |_| Ok(())),
        #[cfg(not(test))]
        None => Err("Sharing requires secure storage".into()),
    }
}

pub(crate) fn load(
    machine: &str,
    stored: Option<String>,
    save: impl FnOnce(&str) -> Result<(), String>,
) -> Result<(tokio_rustls::TlsAcceptor, String), String> {
    let invalid = || "Could not load sharing identity".to_owned();
    let identity: Identity = if let Some(value) = stored {
        serde_json::from_str(&value).map_err(|_| invalid())?
    } else {
        let mut params = rcgen::CertificateParams::default();
        params.distinguished_name = rcgen::DistinguishedName::new();
        params.distinguished_name.push(
            rcgen::DnType::CommonName,
            format!("Voicetypr {}", machine.chars().take(8).collect::<String>()),
        );
        params.is_ca = rcgen::IsCa::NoCa;
        params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
        let now = time::OffsetDateTime::now_utc();
        params.not_before = now - time::Duration::hours(1);
        params.not_after = now + time::Duration::days(7305);
        let key =
            rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(|_| invalid())?;
        let cert = params.self_signed(&key).map_err(|_| invalid())?;
        let identity = Identity {
            key_pkcs8_b64: STANDARD.encode(key.serialize_der()),
            cert_der_b64: STANDARD.encode(cert.der()),
        };
        save(&serde_json::to_string(&identity).map_err(|_| invalid())?)?;
        identity
    };
    let der = STANDARD
        .decode(identity.cert_der_b64)
        .map_err(|_| invalid())?;
    let fingerprint = hex::encode(Sha256::digest(&der));
    let key = PrivatePkcs8KeyDer::from(
        STANDARD
            .decode(identity.key_pkcs8_b64)
            .map_err(|_| invalid())?,
    );
    let mut config = rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|_| invalid())?
        .with_no_client_auth()
        .with_single_cert(vec![der.into()], key.into())
        .map_err(|_| invalid())?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok((
        tokio_rustls::TlsAcceptor::from(Arc::new(config)),
        fingerprint,
    ))
}

#[derive(Debug)]
struct Verifier {
    pin: Option<[u8; 32]>,
    provider: Arc<CryptoProvider>,
}
impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        if let Some(pin) = self.pin {
            if !bool::from(pin.ct_eq(&Sha256::digest(end_entity.as_ref()))) {
                return Err(Error::InvalidCertificate(
                    rustls::CertificateError::ApplicationVerificationFailure,
                ));
            }
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(
            message,
            cert,
            sig,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(
            message,
            cert,
            sig,
            &self.provider.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn config(pin: Option<[u8; 32]>) -> Result<rustls::ClientConfig, Error> {
    let provider = provider();
    Ok(
        rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Verifier { pin, provider }))
            .with_no_client_auth(),
    )
}
pub(crate) fn pinned(fingerprint: &str) -> Result<rustls::ClientConfig, Error> {
    let mut pin = [0; 32];
    hex::decode_to_slice(fingerprint, &mut pin)
        .map_err(|_| Error::General("Invalid server fingerprint".into()))?;
    config(Some(pin))
}

pub(crate) async fn probe(host: &str, port: u16) -> Option<String> {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let name = ServerName::try_from(host.to_owned()).ok()?;
        let tcp = tokio::net::TcpStream::connect((host, port)).await.ok()?;
        let tls = tokio_rustls::TlsConnector::from(Arc::new(config(None).ok()?))
            .connect(name, tcp)
            .await
            .ok()?;
        Some(hex::encode(Sha256::digest(
            tls.get_ref().1.peer_certificates()?.first()?.as_ref(),
        )))
    })
    .await
    .ok()
    .flatten()
}
