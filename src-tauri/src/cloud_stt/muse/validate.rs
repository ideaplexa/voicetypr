use tokio::time::timeout;

use super::protocol::{Authorization, Handshake};
use super::transport::{connect_bounded, handshake_exchange, json_frame, upgrade_request};
use super::types::{MuseError, MODEL, WRITE_TIMEOUT};

pub(crate) async fn validate_key(key: &str) -> Result<(), String> {
    validate_key_at(None, key).await.map_err(validation_error)
}

pub(super) fn validation_error(error: MuseError) -> String {
    match error {
        MuseError::Auth => "Invalid Meta Muse API key".to_string(),
        MuseError::Timeout => {
            "Meta Muse key validation timed out. Check your connection and try again.".to_string()
        }
        MuseError::Network => {
            "Could not reach Meta Muse. Check your connection and try again.".to_string()
        }
        MuseError::RateLimited => "Meta Muse rate limit reached. Try again shortly.".to_string(),
        MuseError::BadRequest => "Invalid Meta Muse key validation request.".to_string(),
        _ => "Meta Muse API key validation failed.".to_string(),
    }
}

pub(super) async fn validate_key_at(endpoint: Option<&str>, key: &str) -> Result<(), MuseError> {
    let (request, token) = upgrade_request(endpoint, key)?;
    let mut stream = connect_bounded(request).await?;
    let handshake = json_frame(&Handshake {
        authorization: Authorization {
            access_token: &token,
        },
        audio_encoding: "PCM_16KHZ",
        model: MODEL,
        mode: "ENDPOINTING",
        language_bias: None,
        keywords: Vec::new(),
    })?;
    let result = handshake_exchange(&mut stream, handshake).await;
    let _ = timeout(WRITE_TIMEOUT, stream.close(None)).await;
    result
}
