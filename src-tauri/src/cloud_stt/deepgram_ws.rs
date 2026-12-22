//! Deepgram realtime STT over WebSocket — plan 044.
//!
//! A synchronous [`StreamHandle`] bridged to an async `wss` task via a
//! bounded mpsc channel. `send_chunk` never waits for the socket; overflow
//! invalidates the stream so REST transcribes the complete recording instead.
//! The task connects with a `Token` auth header on the WS upgrade request
//! (NEVER logged, marked sensitive), streams
//! raw `linear16` binary frames, folds Results messages into committed/tentative
//! preview text, and on finalize sends `CloseStream` then drains remaining Results
//! until the server cleanly closes or a hard timeout fires (then REST-on-WAV is the
//! FALLBACK path; the WS final is authoritative when it succeeds).
//!
//! Completion signal: Deepgram has NO `finished:true` flag. A close resolves
//! `Ok(committed)` ONLY when `CloseStream` was successfully sent AND the server's
//! post-CloseStream `Metadata` summary arrived ([`close_is_complete`]); any other
//! close is an incomplete stream → `Err(Network)` so REST fallback owns the result
//! (Soniox Codex 043b lesson + Codex 044 findings).

use std::time::Duration;

use reqwest::header::{HeaderValue, AUTHORIZATION};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::ws_audio::{drive, Frame};
use super::ws_session::{self, AudioQueue, StreamHandle};
use crate::cloud_stt::common::SttError;
use crate::cloud_stt::deepgram::is_nova3;
use crate::cloud_stt::deepgram_rt::{DeepgramRtFolder, DeepgramRtPartial, DeepgramRtResponse};

/// Deepgram realtime WebSocket endpoint — SAME origin as the REST API
/// (`api.deepgram.com`), so warm-up already covers it.
const RT_ENDPOINT: &str = "wss://api.deepgram.com/v1/listen";
/// Deepgram drops idle sockets after ~10-12s; keepalive well under that.
const KEEPALIVE_EVERY: Duration = Duration::from_secs(5);
/// Connection parameters. `api_key` is written only into the WS upgrade header and
/// is never logged.
pub(crate) struct DeepgramStreamConfig {
    pub api_key: String,
    /// Deepgram model id selected in the cloud model catalog (e.g. `nova-3`).
    pub model: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub language: Option<String>,
    pub keyterms: Vec<String>,
}

/// Connect on the worker; recording can enqueue bounded audio immediately.
pub(crate) fn open(
    config: DeepgramStreamConfig,
    on_partial: impl Fn(DeepgramRtPartial) + Send + 'static,
) -> StreamHandle {
    ws_session::spawn(config.sample_rate, config.channels, |audio| async move {
        let url = build_listen_url(&config)?;
        // Auth belongs only on the upgrade request. Never log the request or key.
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|_| SttError::Network)?;
        let mut auth = HeaderValue::from_str(&format!("Token {}", config.api_key))
            .map_err(|_| SttError::Auth)?;
        auth.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, auth);
        let stream = ws_session::connect(request, "Deepgram").await?;
        run_connected(stream, audio, on_partial).await
    })
}

/// Build the WS upgrade URL with all streaming query params. The API key is NOT in
/// the URL — it goes in the `Authorization` header on the upgrade request.
/// Keyterms are appended (and percent-encoded) only for Nova-3.
fn build_listen_url(config: &DeepgramStreamConfig) -> Result<reqwest::Url, SttError> {
    let mut url = reqwest::Url::parse(RT_ENDPOINT).map_err(|_| SttError::BadResponse)?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("model", &config.model);
        if let Some(lang) = config
            .language
            .as_deref()
            .map(str::trim)
            .filter(|l| !l.is_empty())
        {
            q.append_pair("language", lang);
        }
        q.append_pair("encoding", "linear16");
        q.append_pair("sample_rate", &config.sample_rate.to_string());
        q.append_pair("channels", &config.channels.to_string());
        q.append_pair("interim_results", "true");
        q.append_pair("smart_format", "true");
        q.append_pair("mip_opt_out", "true");
        q.append_pair("filler_words", "true");
        if is_nova3(&config.model) {
            for term in &config.keyterms {
                q.append_pair("keyterm", term);
            }
            if !config.keyterms.is_empty() {
                q.append_pair("redact_usage", "true");
            }
        }
    }
    Ok(url)
}

/// The close-authority state machine (Codex 044 findings): a server close/EOF may
/// resolve `Ok(committed)` ONLY when we successfully sent `CloseStream` (`finalizing`;
/// a failed send bails to Err before ever reaching a close) AND the server confirmed
/// the flush with its post-CloseStream `Metadata` summary. Every other close is an
/// incomplete stream → the caller's REST-on-WAV fallback owns the result.
fn close_is_complete(finalizing: bool, saw_final_metadata: bool) -> bool {
    finalizing && saw_final_metadata
}

pub(super) async fn run_connected<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: tokio_tungstenite::WebSocketStream<S>,
    audio: AudioQueue,
    on_partial: impl Fn(DeepgramRtPartial),
) -> Result<String, SttError> {
    let mut folder = DeepgramRtFolder::new();
    let mut last_committed = String::new();
    let mut last_tentative = String::new();
    let mut saw_final_metadata = false;
    drive(
        stream,
        audio,
        KEEPALIVE_EVERY,
        r#"{"type":"KeepAlive"}"#,
        r#"{"type":"CloseStream"}"#,
        move |frame, finalizing| {
            let Frame::Text(text) = frame else {
                if close_is_complete(finalizing, saw_final_metadata) {
                    return Ok(Some(folder.committed().to_string()));
                }
                log::warn!(
                    "Deepgram RT socket closed without a completed shutdown \
                 (finalizing={finalizing}, metadata={saw_final_metadata}); \
                 treating stream as incomplete"
                );
                return Err(SttError::Network);
            };
            let response: DeepgramRtResponse =
                serde_json::from_str(text).map_err(|_| SttError::BadResponse)?;
            if response.r#type == "Results" {
                let partial = folder.ingest(&response);
                if partial.committed != last_committed || partial.tentative != last_tentative {
                    last_committed = partial.committed.clone();
                    last_tentative = partial.tentative.clone();
                    on_partial(partial);
                }
            } else if finalizing && response.r#type == "Metadata" {
                // Only a post-CloseStream summary proves every Result was flushed.
                saw_final_metadata = true;
            }
            Ok(None)
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_listen_url_has_required_params_omits_empty_language_and_hides_key() {
        let config = DeepgramStreamConfig {
            model: "nova-3".to_string(),
            api_key: "secret-key".to_string(),
            sample_rate: 16_000,
            channels: 1,
            language: None,
            keyterms: vec![],
        };
        let url = build_listen_url(&config).unwrap();
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let key_of = |k: &str| {
            pairs
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.clone())
        };

        // Required params present.
        assert_eq!(key_of("model").as_deref(), Some("nova-3"));
        assert_eq!(key_of("encoding").as_deref(), Some("linear16"));
        assert_eq!(key_of("sample_rate").as_deref(), Some("16000"));
        assert_eq!(key_of("channels").as_deref(), Some("1"));
        assert_eq!(key_of("interim_results").as_deref(), Some("true"));
        assert_eq!(key_of("smart_format").as_deref(), Some("true"));
        assert_eq!(key_of("mip_opt_out").as_deref(), Some("true"));

        // Language omitted when empty/None; fillers stay server-verbatim.
        assert!(key_of("language").is_none());
        assert_eq!(key_of("filler_words").as_deref(), Some("true"));
        assert!(key_of("redact_usage").is_none());

        // API key is NOT in the URL.
        assert!(!url.as_str().contains("secret-key"));
    }

    #[test]
    fn build_listen_url_always_keeps_filler_words() {
        let url_for = |language: Option<&str>| {
            build_listen_url(&DeepgramStreamConfig {
                model: "nova-3".to_string(),
                api_key: "k".to_string(),
                sample_rate: 16_000,
                channels: 1,
                language: language.map(str::to_string),
                keyterms: vec![],
            })
            .unwrap()
        };
        let fillers = |url: &reqwest::Url| {
            url.query_pairs()
                .find(|(k, _)| k == "filler_words")
                .map(|(_, v)| v.to_string())
        };
        for language in [Some("de"), Some("en"), Some("en-US"), Some(""), None] {
            assert_eq!(
                fillers(&url_for(language)).as_deref(),
                Some("true"),
                "{language:?} must keep fillers"
            );
        }
    }

    #[test]
    fn build_listen_url_includes_language_and_percent_encodes_keyterms() {
        let config = DeepgramStreamConfig {
            model: "nova-3".to_string(),
            api_key: "k".to_string(),
            sample_rate: 48_000,
            channels: 2,
            language: Some("en".to_string()),
            keyterms: vec!["Foo Bar".to_string(), "baz&qux".to_string()],
        };
        let url = build_listen_url(&config).unwrap();
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let keyterm_vals: Vec<&str> = pairs
            .iter()
            .filter(|(k, _)| k == "keyterm")
            .map(|(_, v)| v.as_str())
            .collect();

        // Language present.
        assert_eq!(
            pairs
                .iter()
                .find(|(k, _)| k == "language")
                .map(|(_, v)| v.as_str()),
            Some("en")
        );
        assert_eq!(
            pairs
                .iter()
                .find(|(k, _)| k == "channels")
                .map(|(_, v)| v.as_str()),
            Some("2")
        );
        assert_eq!(
            pairs
                .iter()
                .find(|(k, _)| k == "sample_rate")
                .map(|(_, v)| v.as_str()),
            Some("48000")
        );

        // Keyterms appended in order, decoded back to their original values (proves
        // percent-encoding round-trips), and usage redaction follows them.
        assert_eq!(keyterm_vals, vec!["Foo Bar", "baz&qux"]);
        assert_eq!(
            pairs
                .iter()
                .find(|(k, _)| k == "redact_usage")
                .map(|(_, v)| v.as_str()),
            Some("true")
        );

        // API key is NOT in the URL.
        assert!(!url.as_str().contains("&api_key"));
    }

    #[test]
    fn build_listen_url_omits_keyterms_and_usage_redaction_for_non_nova3() {
        let config = DeepgramStreamConfig {
            model: "nova-2".to_string(),
            api_key: "k".to_string(),
            sample_rate: 16_000,
            channels: 1,
            language: Some("en".to_string()),
            keyterms: vec!["Tauri".to_string()],
        };
        let url = build_listen_url(&config).unwrap();
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert!(!pairs.iter().any(|(k, _)| k == "keyterm"));
        assert!(!pairs.iter().any(|(k, _)| k == "redact_usage"));
        assert!(pairs
            .iter()
            .any(|(k, v)| k == "filler_words" && v == "true"));
    }

    #[test]
    fn close_is_complete_requires_both_closestream_and_metadata() {
        // Codex 044 findings pinned: a close may only be authoritative when
        // CloseStream was successfully sent AND the flush-complete Metadata
        // arrived. (A failed CloseStream send never reaches a close — the task
        // bails to Err immediately — so `finalizing` here means "sent OK".)
        assert!(!close_is_complete(false, false)); // server closed mid-stream
        assert!(!close_is_complete(false, true)); // stray Metadata pre-finalize never set anyway
        assert!(!close_is_complete(true, false)); // abnormal close mid-drain (no flush confirm)
        assert!(close_is_complete(true, true)); // documented shutdown: CloseStream → Metadata → close
    }
}
