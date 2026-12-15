//! Deepgram cloud STT via the pre-recorded `/v1/listen` endpoint.
//!
//! Deepgram differs from the OpenAI-compatible providers: `Token` auth (not
//! Bearer), a raw audio body (not multipart), the model in the query string,
//! and a nested transcript path in the response.

use super::common::{self, AuthScheme};
use std::path::Path;
use tauri::AppHandle;

// /v1/auth/token validates any key; /v1/projects needs `project:read`, absent on default tokens.
pub(super) async fn validate_key(key: &str) -> Result<(), String> {
    common::get_validate(
        "https://api.deepgram.com/v1/auth/token",
        AuthScheme::Token,
        key,
        "Deepgram",
    )
    .await
    .map_err(|e| e.message("Deepgram"))
}
/// Returns true for the Nova-3 model family, the only Deepgram models that
/// accept the repeatable `keyterm` query param. Nova-2 exposes a different
/// `keywords` knob (out of scope), so vocabulary terms are emitted only here.
pub(super) fn is_nova3(model: &str) -> bool {
    model.eq_ignore_ascii_case("nova-3") || model.to_lowercase().starts_with("nova-3-")
}

/// Without `filler_words=true` Deepgram deletes every "um" and "uh" it hears,
/// in any language: German "um" ("in order to") is a real word. Outside
/// English the fillers are kept, so nothing the speaker said goes missing.
/// English keeps Deepgram's default, which the app's own filler removal also covers.
pub(super) fn keeps_filler_words(language: Option<&str>) -> bool {
    language
        .map(str::trim)
        .and_then(|lang| lang.split(['-', '_']).next())
        .is_some_and(|base| !base.is_empty() && !base.eq_ignore_ascii_case("en"))
}

/// Build the repeatable query params for a `/v1/listen` request. The model,
/// `smart_format=true` and `mip_opt_out=true` (keeps the audio out of
/// Deepgram's Model Improvement Program) are always present; `paragraphs`, `diarize` and
/// `language` are added when requested, and `filler_words=true` for a language
/// other than English. Vocabulary `keyterm` params are
/// appended (one per term, in order) only for Nova-3 model ids.
fn build_listen_params(
    model: &str,
    language: Option<&str>,
    keyterms: &[String],
    diarize: bool,
    paragraphs: bool,
) -> Vec<(&'static str, String)> {
    let mut params: Vec<(&'static str, String)> = vec![
        ("model", model.to_string()),
        ("smart_format", "true".to_string()),
        ("mip_opt_out", "true".to_string()),
    ];
    if paragraphs {
        params.push(("paragraphs", "true".to_string()));
    }
    if diarize {
        params.push(("diarize", "true".to_string()));
    }
    if let Some(lang) = language.map(str::trim).filter(|lang| !lang.is_empty()) {
        params.push(("language", lang.to_string()));
    }
    if keeps_filler_words(language) {
        params.push(("filler_words", "true".to_string()));
    }
    if is_nova3(model) {
        for term in keyterms {
            params.push(("keyterm", term.clone()));
        }
    }
    params
}

/// Load the personal dictionary and compile it into Deepgram keyterms. Failures
/// to read settings are non-fatal (transcription continues without vocabulary),
/// mirroring how Soniox loads its context.
fn compile_keyterms(app: &AppHandle, language: Option<&str>) -> Vec<String> {
    match crate::writing::load_writing_settings(app) {
        Ok(settings) => crate::writing::compile_deepgram_keyterms(&settings, language),
        Err(err) => {
            log::warn!(
                "Failed to load writing settings for Deepgram keyterms; continuing without vocabulary: {err}"
            );
            Vec::new()
        }
    }
}

pub(super) async fn transcribe_typed(
    app: &AppHandle,
    key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
) -> Result<String, common::SttError> {
    let keyterms = compile_keyterms(app, language);
    let paragraphs = crate::commands::settings::read_transcript_paragraphs(app);
    transcribe_at(
        "https://api.deepgram.com",
        key,
        model,
        audio_path,
        language,
        &keyterms,
        paragraphs,
    )
    .await
}

/// The transcript text of a `/v1/listen` response. With `paragraphs` on, the
/// paragraph-formatted transcript (blank line between paragraphs) is preferred;
/// a response without it falls back to the plain transcript.
fn extract_transcript(json: &serde_json::Value, paragraphs: bool) -> Option<String> {
    if paragraphs {
        if let Some(text) = json
            .pointer("/results/channels/0/alternatives/0/paragraphs/transcript")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            return Some(text.to_string());
        }
    }
    json.pointer("/results/channels/0/alternatives/0/transcript")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

pub(super) async fn transcribe_at(
    base_url: &str,
    key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    keyterms: &[String],
    paragraphs: bool,
) -> Result<String, common::SttError> {
    use tokio::fs;

    let bytes = fs::read(audio_path)
        .await
        .map_err(|_| common::SttError::BadResponse)?;

    let params = build_listen_params(model, language, keyterms, false, paragraphs);
    let endpoint = format!("{}/v1/listen", base_url);

    let client = common::http_client();
    common::with_retry(|| {
        let body = bytes.clone();
        let client = client.clone();
        let params = params.clone();
        let endpoint = endpoint.clone();
        async move {
            common::check_submission()?;
            let resp = client
                .post(&endpoint)
                .query(&params)
                .header("Authorization", format!("Token {}", key))
                .header("Content-Type", "audio/wav")
                .body(body)
                .send()
                .await
                .map_err(|e| common::classify_reqwest_err(&e))?;

            if !resp.status().is_success() {
                return Err(common::log_http_body(resp, "Deepgram transcription").await);
            }

            let json: serde_json::Value = resp
                .json()
                .await
                .map_err(|_| common::SttError::BadResponse)?;
            extract_transcript(&json, paragraphs).ok_or(common::SttError::BadResponse)
        }
    })
    .await
}

pub(super) async fn transcribe_typed_diarized(
    app: &AppHandle,
    key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
) -> Result<super::CloudTranscript, common::SttError> {
    let keyterms = compile_keyterms(app, language);
    transcribe_at_diarized(
        "https://api.deepgram.com",
        key,
        model,
        audio_path,
        language,
        &keyterms,
    )
    .await
}

pub(super) async fn transcribe_at_diarized(
    base_url: &str,
    key: &str,
    model: &str,
    audio_path: &Path,
    language: Option<&str>,
    keyterms: &[String],
) -> Result<super::CloudTranscript, common::SttError> {
    use tokio::fs;

    let bytes = fs::read(audio_path)
        .await
        .map_err(|_| common::SttError::BadResponse)?;

    // Diarized text carries per-speaker lines; Deepgram paragraphs would add speaker
    // headers to it, so paragraph formatting stays off here.
    let params = build_listen_params(model, language, keyterms, true, false);
    let endpoint = format!("{}/v1/listen", base_url);

    let client = common::http_client();
    common::with_retry(|| {
        let body = bytes.clone();
        let client = client.clone();
        let params = params.clone();
        let endpoint = endpoint.clone();
        async move {
            common::check_submission()?;
            let resp = client
                .post(&endpoint)
                .query(&params)
                .header("Authorization", format!("Token {}", key))
                .header("Content-Type", "audio/wav")
                .body(body)
                .send()
                .await
                .map_err(|e| common::classify_reqwest_err(&e))?;

            if !resp.status().is_success() {
                return Err(common::log_http_body(resp, "Deepgram diarized transcription").await);
            }

            let json: serde_json::Value = resp
                .json()
                .await
                .map_err(|_| common::SttError::BadResponse)?;
            parse_diarized_response(json).ok_or(common::SttError::BadResponse)
        }
    })
    .await
}

fn parse_diarized_response(json: serde_json::Value) -> Option<super::CloudTranscript> {
    let alt = json.pointer("/results/channels/0/alternatives/0")?;
    let text = alt.get("transcript")?.as_str()?.to_string();
    let words = alt
        .get("words")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(parse_deepgram_word).collect())
        .unwrap_or_default();
    Some(super::CloudTranscript {
        words,
        ..text.into()
    })
}

fn parse_deepgram_word(w: &serde_json::Value) -> Option<crate::transcription::TranscriptionWord> {
    let text = w
        .get("punctuated_word")
        .and_then(|v| v.as_str())
        .or_else(|| w.get("word").and_then(|v| v.as_str()))?
        .to_string();
    let start_ms = w
        .get("start")
        .and_then(|v| v.as_f64())
        .map(|s| (s * 1000.0).round() as u64);
    let end_ms = w
        .get("end")
        .and_then(|v| v.as_f64())
        .map(|s| (s * 1000.0).round() as u64);
    let speaker_id = w
        .get("speaker")
        .and_then(|v| v.as_i64())
        .map(|n| format!("Speaker {n}"));
    let confidence = w
        .get("confidence")
        .and_then(|v| v.as_f64())
        .map(|c| c as f32);
    Some(crate::transcription::TranscriptionWord {
        text,
        start_ms,
        end_ms,
        speaker_id,
        confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        build_listen_params, common, extract_transcript, parse_deepgram_word,
        parse_diarized_response, transcribe_at, transcribe_at_diarized,
    };
    use std::io::Write;
    use tempfile::NamedTempFile;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn audio_file() -> NamedTempFile {
        let mut file = NamedTempFile::new().unwrap();
        file.write_all(b"wav").unwrap();
        file
    }

    #[tokio::test]
    async fn changing_source_after_a_transient_response_prevents_a_second_audio_submission() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(503))
            .expect(1)
            .mount(&server)
            .await;
        let audio = audio_file();
        let allowed = std::sync::atomic::AtomicBool::new(true);
        let result = common::guard_submissions(
            move || allowed.swap(false, std::sync::atomic::Ordering::SeqCst),
            transcribe_at(
                &server.uri(),
                "fixture",
                "nova-3",
                audio.path(),
                None,
                &[],
                false,
            ),
        )
        .await;
        assert!(matches!(result, Err(common::SttError::SourceChanged)));
    }

    #[tokio::test]
    async fn transcribe_at_posts_token_auth_raw_body_and_parses_nested_transcript() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/listen"))
            .and(header("authorization", "Token k"))
            .and(header("content-type", "audio/wav"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": {
                    "channels": [{
                        "alternatives": [{
                            "transcript": "hi"
                        }]
                    }]
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let audio = audio_file();

        let text = transcribe_at(
            &server.uri(),
            "k",
            "nova-3",
            audio.path(),
            Some("en"),
            &[],
            false,
        )
        .await
        .unwrap();

        assert_eq!(text, "hi");
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].body.is_empty());
        assert_eq!(
            requests[0].url.query(),
            Some("model=nova-3&smart_format=true&mip_opt_out=true&language=en")
        );
    }

    #[test]
    fn listen_params_keep_filler_words_only_outside_english() {
        let has_fillers = |language: Option<&str>| {
            build_listen_params("nova-3", language, &[], false, false)
                .iter()
                .any(|(k, v)| *k == "filler_words" && v == "true")
        };
        for language in ["de", "fr", "es", "it", "pt", "nl", "pl", "de-AT", "pt_BR"] {
            assert!(has_fillers(Some(language)), "{language} must keep fillers");
        }
        for language in [Some("en"), Some("en-US"), Some("EN"), Some(""), None] {
            assert!(
                !has_fillers(language),
                "{language:?} keeps Deepgram's default"
            );
        }
        assert!(build_listen_params("nova-3", Some("de"), &[], true, false)
            .iter()
            .any(|(k, v)| *k == "filler_words" && v == "true"));
    }

    #[tokio::test]
    async fn transcribe_at_maps_auth_error_without_retry() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/listen"))
            .respond_with(ResponseTemplate::new(401))
            .expect(1)
            .mount(&server)
            .await;
        let audio = audio_file();

        let error = transcribe_at(&server.uri(), "k", "nova-3", audio.path(), None, &[], false)
            .await
            .unwrap_err();

        assert!(matches!(error, common::SttError::Auth));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
    #[tokio::test]
    async fn transcribe_at_appends_nova3_keyterm_params() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/listen"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": {
                    "channels": [{ "alternatives": [{ "transcript": "hi" }] }]
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let audio = audio_file();
        let keyterms = vec!["shadcn ui".to_string(), "Tauri".to_string()];

        transcribe_at(
            &server.uri(),
            "k",
            "nova-3",
            audio.path(),
            Some("en"),
            &keyterms,
            false,
        )
        .await
        .unwrap();

        let request = &server.received_requests().await.unwrap()[0];
        let emitted: Vec<String> = request
            .url
            .query_pairs()
            .filter(|(k, _)| k.as_ref() == "keyterm")
            .map(|(_, v)| v.to_string())
            .collect();
        assert_eq!(emitted, vec!["shadcn ui".to_string(), "Tauri".to_string()]);
        // Terms with spaces/slashes are URL-encoded by reqwest but decode back
        // intact, and the model stays Nova-3 with smart_format on.
        let model = request
            .url
            .query_pairs()
            .find(|(k, _)| k.as_ref() == "model")
            .map(|(_, v)| v.to_string());
        assert_eq!(model, Some("nova-3".to_string()));
    }

    #[tokio::test]
    async fn transcribe_at_omits_keyterm_params_for_non_nova3_model() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/listen"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": {
                    "channels": [{ "alternatives": [{ "transcript": "hi" }] }]
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let audio = audio_file();
        // Terms are supplied but Nova-2 has no keyterm knob, so none may be sent.
        let keyterms = vec!["shadcn ui".to_string()];

        transcribe_at(
            &server.uri(),
            "k",
            "nova-2",
            audio.path(),
            Some("en"),
            &keyterms,
            false,
        )
        .await
        .unwrap();

        let request = &server.received_requests().await.unwrap()[0];
        let has_keyterm = request
            .url
            .query_pairs()
            .any(|(k, _)| k.as_ref() == "keyterm");
        assert!(!has_keyterm);
        let model = request
            .url
            .query_pairs()
            .find(|(k, _)| k.as_ref() == "model")
            .map(|(_, v)| v.to_string());
        assert_eq!(model, Some("nova-2".to_string()));
    }

    #[tokio::test]
    async fn transcribe_at_requests_paragraphs_and_reads_the_paragraph_transcript() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/listen"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": {
                    "channels": [{
                        "alternatives": [{
                            "transcript": "One. Two.",
                            "paragraphs": {
                                "transcript": "\nOne.\n\nTwo.",
                                "paragraphs": []
                            }
                        }]
                    }]
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let audio = audio_file();

        let text = transcribe_at(
            &server.uri(),
            "k",
            "nova-3",
            audio.path(),
            Some("en"),
            &[],
            true,
        )
        .await
        .unwrap();

        assert_eq!(text, "One.\n\nTwo.");
        let requests = server.received_requests().await.unwrap();
        assert_eq!(
            requests[0].url.query(),
            Some("model=nova-3&smart_format=true&mip_opt_out=true&paragraphs=true&language=en")
        );
    }

    #[tokio::test]
    async fn transcribe_at_falls_back_to_plain_transcript_without_paragraphs() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/listen"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": {
                    "channels": [{ "alternatives": [{ "transcript": "hi there" }] }]
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let audio = audio_file();

        let text = transcribe_at(&server.uri(), "k", "nova-3", audio.path(), None, &[], true)
            .await
            .unwrap();

        assert_eq!(text, "hi there");
    }

    #[test]
    fn extract_transcript_prefers_paragraphs_only_when_asked() {
        let json = serde_json::json!({
            "results": { "channels": [{ "alternatives": [{
                "transcript": "A. B.",
                "paragraphs": { "transcript": "A.\n\nB." }
            }]}]}
        });
        assert_eq!(extract_transcript(&json, true).as_deref(), Some("A.\n\nB."));
        assert_eq!(extract_transcript(&json, false).as_deref(), Some("A. B."));

        let blank = serde_json::json!({
            "results": { "channels": [{ "alternatives": [{
                "transcript": "A. B.",
                "paragraphs": { "transcript": "  " }
            }]}]}
        });
        assert_eq!(extract_transcript(&blank, true).as_deref(), Some("A. B."));
        assert_eq!(extract_transcript(&serde_json::json!({}), true), None);
    }

    #[tokio::test]
    async fn transcribe_at_diarized_never_requests_paragraphs() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/listen"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": { "channels": [{ "alternatives": [{ "transcript": "hi", "words": [] }] }] }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let audio = audio_file();

        transcribe_at_diarized(&server.uri(), "k", "nova-3", audio.path(), None, &[])
            .await
            .unwrap();

        let request = &server.received_requests().await.unwrap()[0];
        assert!(!request
            .url
            .query_pairs()
            .any(|(k, _)| k.as_ref() == "paragraphs"));
        assert!(request
            .url
            .query_pairs()
            .any(|(k, v)| k.as_ref() == "mip_opt_out" && v.as_ref() == "true"));
    }

    #[tokio::test]
    async fn transcribe_at_diarized_appends_nova3_keyterm_params() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/listen"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "results": {
                    "channels": [{
                        "alternatives": [{ "transcript": "hi", "words": [] }]
                    }]
                }
            })))
            .expect(1)
            .mount(&server)
            .await;
        let audio = audio_file();
        let keyterms = vec!["Tauri".to_string()];

        transcribe_at_diarized(
            &server.uri(),
            "k",
            "nova-3",
            audio.path(),
            Some("en"),
            &keyterms,
        )
        .await
        .unwrap();

        let request = &server.received_requests().await.unwrap()[0];
        let emitted: Vec<String> = request
            .url
            .query_pairs()
            .filter(|(k, _)| k.as_ref() == "keyterm")
            .map(|(_, v)| v.to_string())
            .collect();
        assert_eq!(emitted, vec!["Tauri".to_string()]);
        let diarize = request
            .url
            .query_pairs()
            .find(|(k, _)| k.as_ref() == "diarize")
            .map(|(_, v)| v.to_string());
        assert_eq!(diarize, Some("true".to_string()));
    }

    #[test]
    fn parse_deepgram_word_uses_punctuated_word_and_maps_fields() {
        let w = serde_json::json!({
            "word": "hello",
            "punctuated_word": "Hello,",
            "start": 0.5,
            "end": 1.25,
            "confidence": 0.98,
            "speaker": 1
        });
        let word = parse_deepgram_word(&w).unwrap();
        assert_eq!(word.text, "Hello,");
        assert_eq!(word.start_ms, Some(500));
        assert_eq!(word.end_ms, Some(1250));
        assert_eq!(word.speaker_id, Some("Speaker 1".to_string()));
        assert!((word.confidence.unwrap() - 0.98_f32).abs() < 0.001);
    }

    #[test]
    fn parse_deepgram_word_falls_back_to_word_when_no_punctuated() {
        let w = serde_json::json!({
            "word": "world",
            "start": 1.0,
            "end": 1.5,
            "confidence": 0.9,
            "speaker": 0
        });
        let word = parse_deepgram_word(&w).unwrap();
        assert_eq!(word.text, "world");
        assert_eq!(word.speaker_id, Some("Speaker 0".to_string()));
    }

    #[test]
    fn parse_deepgram_word_returns_none_for_missing_text() {
        let w = serde_json::json!({ "start": 0.0, "end": 0.5 });
        assert!(parse_deepgram_word(&w).is_none());
    }

    #[test]
    fn parse_diarized_response_two_speakers_multiple_words() {
        let json = serde_json::json!({
            "results": {
                "channels": [{
                    "alternatives": [{
                        "transcript": "Hello world thanks",
                        "words": [
                            {
                                "word": "hello", "punctuated_word": "Hello",
                                "start": 0.0, "end": 0.5,
                                "confidence": 0.99, "speaker": 0
                            },
                            {
                                "word": "world", "punctuated_word": "world",
                                "start": 0.6, "end": 1.1,
                                "confidence": 0.95, "speaker": 0
                            },
                            {
                                "word": "thanks", "punctuated_word": "thanks.",
                                "start": 1.5, "end": 2.0,
                                "confidence": 0.88, "speaker": 1
                            }
                        ]
                    }]
                }]
            }
        });
        let ct = parse_diarized_response(json).unwrap();
        assert_eq!(ct.text, "Hello world thanks");
        assert_eq!(ct.words.len(), 3);
        assert_eq!(ct.words[0].text, "Hello");
        assert_eq!(ct.words[0].speaker_id, Some("Speaker 0".to_string()));
        assert_eq!(ct.words[0].start_ms, Some(0));
        assert_eq!(ct.words[0].end_ms, Some(500));
        assert_eq!(ct.words[2].text, "thanks.");
        assert_eq!(ct.words[2].speaker_id, Some("Speaker 1".to_string()));
        assert_eq!(ct.words[2].start_ms, Some(1500));
        assert_eq!(ct.words[2].end_ms, Some(2000));
    }

    #[test]
    fn parse_diarized_response_no_words_field_gives_empty_vec() {
        let json = serde_json::json!({
            "results": {
                "channels": [{
                    "alternatives": [{
                        "transcript": "hi there"
                    }]
                }]
            }
        });
        let ct = parse_diarized_response(json).unwrap();
        assert_eq!(ct.text, "hi there");
        assert!(ct.words.is_empty());
    }
}
