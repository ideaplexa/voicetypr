use super::contract::{output_token_cap_for_input, AiPolishRequest};
use super::error::{map_http_status, map_reqwest_error, AiProviderError, MappedAiProviderError};
use super::genai_runtime::AiKeyResolver;
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Upper bound (in bytes) on OpenAI-compatible HTTP response bodies so a hostile
/// or misbehaving custom endpoint cannot exhaust client memory.
pub(crate) const MAX_OPENAI_COMPATIBLE_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Returns true for IPv4 link-local (`169.254.0.0/16`), IPv6 link-local
/// (`fe80::/10`), and IPv4-mapped/compatible forms of IPv4 link-local addresses.
pub(crate) fn is_link_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => {
            let mapped_link_local = v6
                .to_ipv4_mapped()
                .or_else(|| v6.to_ipv4())
                .is_some_and(|v4| v4.is_link_local());
            (0xfe80..=0xfebf).contains(&v6.segments()[0]) || mapped_link_local
        }
    }
}

pub(crate) fn validate_resolved_ips(addrs: impl IntoIterator<Item = IpAddr>) -> Result<(), String> {
    for ip in addrs {
        if is_link_local_ip(ip) {
            return Err("Endpoint resolves to a disallowed link-local address".to_string());
        }
    }
    Ok(())
}

/// Resolve the endpoint's hostname (if not already an IP literal) and reject
/// any link-local target (e.g. cloud metadata `169.254.169.254` or `fe80::/10`)
/// before sending an HTTP request.
pub(crate) async fn validate_resolved_endpoint_ips(raw_url: &str) -> Result<(), String> {
    let url = reqwest::Url::parse(raw_url).map_err(|_| "Invalid endpoint URL".to_string())?;
    let Some(host) = url.host_str() else {
        return Err("Invalid endpoint URL".to_string());
    };
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(v4) = bare_host.parse::<Ipv4Addr>() {
        return validate_resolved_ips([IpAddr::V4(v4)]);
    }
    if let Ok(v6) = bare_host.parse::<Ipv6Addr>() {
        return validate_resolved_ips([IpAddr::V6(v6)]);
    }
    let port = url.port_or_known_default().unwrap_or(443);
    if let Ok(resolved) = tokio::net::lookup_host((bare_host, port)).await {
        validate_resolved_ips(resolved.map(|socket| socket.ip()))?;
    }
    Ok(())
}

async fn read_capped_response_text(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<String, MappedAiProviderError> {
    if let Some(content_length) = response.content_length() {
        if content_length > max_bytes as u64 {
            return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| MappedAiProviderError::new(map_reqwest_error(&error)))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8(buf).map_err(|_| MappedAiProviderError::new(AiProviderError::BadResponse))
}

#[derive(Clone)]
pub struct OpenAiCompatibleRuntime {
    client: reqwest::Client,
    key_resolver: AiKeyResolver,
    base_url: String,
    no_auth: bool,
    key_provider_id: String,
    extra_headers: Vec<(String, String)>,
}

impl OpenAiCompatibleRuntime {
    pub fn new(
        client: reqwest::Client,
        key_resolver: AiKeyResolver,
        base_url: String,
        no_auth: bool,
        key_provider_id: String,
        extra_headers: Vec<(String, String)>,
    ) -> Self {
        Self {
            client,
            key_resolver,
            base_url,
            no_auth,
            key_provider_id,
            extra_headers,
        }
    }

    pub async fn polish(&self, request: &AiPolishRequest) -> Result<String, MappedAiProviderError> {
        validate_resolved_endpoint_ips(&self.base_url)
            .await
            .map_err(|_| MappedAiProviderError::new(AiProviderError::BadResponse))?;

        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let mut payload = json!({
            "model": request.model_id,
            "messages": [
                { "role": "system", "content": request.prompt },
                { "role": "user", "content": request.user_data() }
            ],
            "temperature": 0.2,
            "max_tokens": request.max_output_tokens.unwrap_or_else(|| output_token_cap_for_input(request.input_text.len(), 0, None)),
            "stream": false
        });
        if request.provider_id == "openrouter" {
            if let Some(effort) = super::catalog::reasoning_effort(
                "openrouter",
                &request.model_id,
                request.reasoning_level.as_deref(),
            ) {
                payload["reasoning"] = json!({"effort": effort, "exclude": true});
            }
            if super::catalog::all_provider_models("openrouter")
                .into_iter()
                .any(|model| model.model_id == request.model_id && !model.temperature)
            {
                payload
                    .as_object_mut()
                    .expect("payload object")
                    .remove("temperature");
            }
        }
        let mut builder = self.client.post(url).json(&payload);
        if !self.no_auth {
            let key = (self.key_resolver)(&self.key_provider_id)
                .ok_or_else(|| MappedAiProviderError::new(AiProviderError::MissingApiKey))?;
            builder = builder.bearer_auth(key);
        }
        for (name, value) in &self.extra_headers {
            builder = builder.header(name.as_str(), value.as_str());
        }

        let response = builder
            .send()
            .await
            .map_err(|error| MappedAiProviderError::new(map_reqwest_error(&error)))?;
        let status = response.status();
        let headers = response.headers().clone();
        let body =
            read_capped_response_text(response, MAX_OPENAI_COMPATIBLE_RESPONSE_BYTES).await?;
        if status != StatusCode::OK {
            return Err(map_http_status(status, Some(&body), Some(&headers)));
        }

        let value: Value = serde_json::from_str(&body)
            .map_err(|_| MappedAiProviderError::new(AiProviderError::BadResponse))?;
        if let Some(reason) = value
            .pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
        {
            if matches!(
                reason.trim().to_ascii_lowercase().as_str(),
                "length" | "max_tokens" | "content_filter" | "refusal" | "incomplete" | "error"
            ) {
                return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
            }
        }
        if value
            .pointer("/choices/0/message/refusal")
            .and_then(Value::as_str)
            .is_some_and(|r| !r.trim().is_empty())
        {
            return Err(MappedAiProviderError::new(AiProviderError::BadResponse));
        }
        value
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .ok_or_else(|| MappedAiProviderError::new(AiProviderError::BadResponse))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn sample_request() -> AiPolishRequest {
        AiPolishRequest {
            kind: Default::default(),
            max_output_tokens: None,
            provider_id: "custom".to_string(),
            model_id: "test-model".to_string(),
            input_text: "hello".to_string(),
            reference: None,
            indic: None,
            needs_output_language_transform: false,
            reasoning_level: None,
            fast_mode: false,
            prompt: "Polish".to_string(),
            prompt_cache_prefix_len: None,
            timeout_ms: 5_000,
        }
    }

    #[tokio::test]
    async fn oversized_custom_response_is_rejected_before_unbounded_buffering() {
        let server = MockServer::start().await;
        let huge = "a".repeat(MAX_OPENAI_COMPATIBLE_RESPONSE_BYTES + 128);
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(huge))
            .mount(&server)
            .await;

        let runtime = OpenAiCompatibleRuntime::new(
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            Arc::new(|_| None),
            server.uri(),
            true,
            "custom".to_string(),
            Vec::new(),
        );

        let err = runtime
            .polish(&sample_request())
            .await
            .expect_err("oversized response must fail");
        assert_eq!(err.error, AiProviderError::BadResponse);
    }

    #[tokio::test]
    async fn no_redirect_client_refuses_to_follow_302_on_custom_endpoint() {
        let target = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{ "message": { "content": "redirected" } }]
            })))
            .mount(&target)
            .await;

        let redirector = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/chat/completions", target.uri())),
            )
            .mount(&redirector)
            .await;

        let runtime = OpenAiCompatibleRuntime::new(
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            Arc::new(|_| None),
            redirector.uri(),
            true,
            "custom".to_string(),
            Vec::new(),
        );

        let err = runtime
            .polish(&sample_request())
            .await
            .expect_err("302 redirect must not be followed");
        assert_ne!(err.error, AiProviderError::MissingApiKey);
        assert!(
            target.received_requests().await.unwrap().is_empty(),
            "redirect target must never receive a request"
        );
    }

    #[test]
    fn validate_resolved_ips_blocks_link_local_addresses() {
        assert!(validate_resolved_ips([IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))]).is_err());
        assert!(validate_resolved_ips([IpAddr::V6("fe80::1".parse().unwrap())]).is_err());
        assert!(validate_resolved_ips([
            IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            IpAddr::V6("::ffff:169.254.169.254".parse().unwrap()),
        ])
        .is_err());
        assert!(validate_resolved_ips([
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20)),
        ])
        .is_ok());
    }
}
