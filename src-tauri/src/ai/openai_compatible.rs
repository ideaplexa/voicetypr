use super::contract::{output_token_cap_for_input, AiPolishRequest};
use super::error::{map_http_status, map_reqwest_error, AiProviderError, MappedAiProviderError};
use super::genai_runtime::AiKeyResolver;
use reqwest::StatusCode;
use serde_json::{json, Value};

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
        let body = response
            .text()
            .await
            .map_err(|error| MappedAiProviderError::new(map_reqwest_error(&error)))?;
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
