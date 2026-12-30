use super::agent_cli::AgentCliRuntime;
use super::catalog;
use super::contract::{AiPolishError, AiPolishRequest, AiPolishResult};
use super::error::{persisted_message, AiProviderError, MappedAiProviderError};
use super::genai_runtime::{AiKeyResolver, GenaiRuntime};
use super::openai_compatible::OpenAiCompatibleRuntime;
use super::providers::PROVIDER_CUSTOM;
use std::collections::HashMap;
use std::time::{Duration, Instant as WallInstant};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
#[cfg(test)]
use validation::validate_ai_output;
use validation::{sanitize_ai_output, validate_ai_output_with_intent};

#[cfg(test)]
mod tests;
mod validation;

#[derive(Clone)]
pub struct AiExecutor {
    genai_runtime: GenaiRuntime,
    openai_compatible_runtime: OpenAiCompatibleRuntime,
    agent_cli_runtime: AgentCliRuntime,
}

#[derive(Clone)]
pub struct OpenAiCompatibleConfig {
    pub base_url: String,
    pub no_auth: bool,
    pub key_provider_id: String,
    pub extra_headers: Vec<(String, String)>,
}

impl OpenAiCompatibleConfig {
    pub fn custom(base_url: String, no_auth: bool) -> Self {
        Self {
            base_url,
            no_auth,
            key_provider_id: PROVIDER_CUSTOM.to_string(),
            extra_headers: Vec::new(),
        }
    }
}

impl AiExecutor {
    pub fn new(
        http_client: reqwest::Client,
        key_resolver: AiKeyResolver,
        custom_base_url: String,
        custom_no_auth: bool,
    ) -> Self {
        Self::with_native_endpoint_overrides(
            http_client,
            key_resolver,
            OpenAiCompatibleConfig::custom(custom_base_url, custom_no_auth),
            HashMap::new(),
        )
    }

    pub fn with_native_endpoint_overrides(
        http_client: reqwest::Client,
        key_resolver: AiKeyResolver,
        openai_compatible_config: OpenAiCompatibleConfig,
        native_endpoint_overrides: HashMap<String, String>,
    ) -> Self {
        Self {
            genai_runtime: GenaiRuntime::with_endpoint_overrides(
                http_client.clone(),
                key_resolver.clone(),
                native_endpoint_overrides,
            ),
            openai_compatible_runtime: OpenAiCompatibleRuntime::new(
                http_client,
                key_resolver,
                openai_compatible_config.base_url,
                openai_compatible_config.no_auth,
                openai_compatible_config.key_provider_id,
                openai_compatible_config.extra_headers,
            ),
            agent_cli_runtime: AgentCliRuntime::new(),
        }
    }

    pub async fn polish(
        &self,
        request: AiPolishRequest,
        cancellation_token: CancellationToken,
    ) -> Result<AiPolishResult, AiPolishError> {
        self.execute_with_timings(
            request,
            cancellation_token,
            &mut super::polish::PolishTimings::default(),
        )
        .await
    }

    pub(crate) async fn execute_with_timings(
        &self,
        request: AiPolishRequest,
        cancellation_token: CancellationToken,
        timings: &mut super::polish::PolishTimings,
    ) -> Result<AiPolishResult, AiPolishError> {
        if crate::enterprise_policy::current().blocks_cloud_polish()
            && !self.is_on_device(&request.provider_id)
        {
            return Err(AiPolishError::new(AiProviderError::PolicyBlocked));
        }
        let mut request = request;
        request.model_id = catalog::resolve_model(&request.provider_id, &request.model_id)
            .ok_or(AiPolishError::new(AiProviderError::UnsupportedProvider))?;
        let start = WallInstant::now();
        let budget = Duration::from_millis(request.timeout_ms);
        let deadline = Instant::now() + budget;
        let mut attempt = 0_u8;
        let mut fast_mode_fallback = false;

        loop {
            let remaining =
                deadline
                    .checked_duration_since(Instant::now())
                    .ok_or(AiPolishError {
                        error: AiProviderError::Timeout,
                        fast_mode_fallback,
                    })?;
            let request_start = WallInstant::now();
            let result = self
                .run_with_budget(
                    &request,
                    cancellation_token.clone(),
                    remaining,
                    fast_mode_fallback,
                )
                .await;
            timings.request += super::polish::elapsed_ms(request_start);

            match result {
                Ok(output_text) => {
                    let validate_start = WallInstant::now();
                    if request.kind == super::contract::RequestKind::Command {
                        let validated = super::command::validate_command_output(&output_text)?;
                        return Ok(AiPolishResult {
                            output_text: validated,
                            provider_id: request.provider_id,
                            model_id: request.model_id,
                            duration_ms: start.elapsed().as_millis() as u64,
                            fast_mode_fallback,
                        });
                    }
                    let (cleaned, truncated) =
                        sanitize_ai_output(&output_text, request.input_text.len());
                    let validation = if truncated {
                        Err(AiProviderError::BadResponse)
                    } else {
                        validate_ai_output_with_intent(
                            &cleaned,
                            &request.input_text,
                            request.needs_output_language_transform,
                            &known_words(&request),
                            request.indic.as_ref(),
                        )
                    };
                    timings.validate += super::polish::elapsed_ms(validate_start);
                    let validated = match validation {
                        Ok(output) => output,
                        Err(error)
                            if attempt == 0
                                && !matches!(error, AiProviderError::OutputGuard(_)) =>
                        {
                            attempt += 1;
                            log::warn!(
                                "AI cleanup response failed validation; retrying once category={}",
                                persisted_message(&error)
                            );
                            continue;
                        }
                        Err(error) => {
                            return Err(AiPolishError {
                                error,
                                fast_mode_fallback,
                            })
                        }
                    };
                    if validated.trim().is_empty() {
                        return Err(AiPolishError {
                            error: AiProviderError::BadResponse,
                            fast_mode_fallback,
                        });
                    }
                    return Ok(AiPolishResult {
                        output_text: validated,
                        provider_id: request.provider_id,
                        model_id: request.model_id,
                        duration_ms: start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
                        fast_mode_fallback,
                    });
                }
                Err(mapped)
                    if request.fast_mode && !fast_mode_fallback && mapped.fast_mode_refused =>
                {
                    // The provider refused the fast tier: retry once at
                    // standard speed without consuming the validation retry.
                    // For OpenAI the retry must send service_tier "default"
                    // explicitly — omitting it falls back to the project's
                    // Default Service Tier, which may itself be fast.
                    fast_mode_fallback = true;
                    request.fast_mode = false;
                    log::warn!(
                        "AI fast mode refused by provider={}; retried at standard speed",
                        request.provider_id
                    );
                    continue;
                }
                Err(mapped) if attempt == 0 && should_retry(&mapped.error) => {
                    attempt += 1;
                    if let Some(retry_after) = mapped.retry_after {
                        let remaining_after_sleep = deadline
                            .checked_duration_since(Instant::now())
                            .ok_or(AiPolishError {
                                error: AiProviderError::Timeout,
                                fast_mode_fallback,
                            })?;
                        if retry_after >= remaining_after_sleep {
                            return Err(AiPolishError {
                                error: mapped.error,
                                fast_mode_fallback,
                            });
                        }
                        wait_for_retry(retry_after, &cancellation_token)
                            .await
                            .map_err(|error| AiPolishError {
                                error,
                                fast_mode_fallback,
                            })?;
                    }
                }
                Err(mapped) => {
                    return Err(AiPolishError {
                        error: mapped.error,
                        fast_mode_fallback,
                    })
                }
            }
        }
    }

    /// Only an OpenAI-compatible server on this computer keeps text here.
    fn is_on_device(&self, provider_id: &str) -> bool {
        crate::ai::catalog::runtime_kind(provider_id) == Some("openai_compatible")
            && is_loopback(self.openai_compatible_runtime.base_url())
    }

    async fn run_with_budget(
        &self,
        request: &AiPolishRequest,
        cancellation_token: CancellationToken,
        remaining: Duration,
        fast_mode_fallback: bool,
    ) -> Result<String, MappedAiProviderError> {
        tokio::select! {
            biased;
            _ = tokio::time::sleep(remaining) => Err(MappedAiProviderError::new(AiProviderError::Timeout)),
            _ = cancellation_token.cancelled() => Err(MappedAiProviderError::new(AiProviderError::Canceled)),
            result = self.execute_once(request, remaining, fast_mode_fallback) => result,
        }
    }

    async fn execute_once(
        &self,
        request: &AiPolishRequest,
        remaining: Duration,
        fast_mode_fallback: bool,
    ) -> Result<String, MappedAiProviderError> {
        if crate::ai::catalog::is_native_provider(&request.provider_id) {
            self.genai_runtime.polish(request, fast_mode_fallback).await
        } else if crate::ai::catalog::runtime_kind(&request.provider_id)
            == Some("openai_compatible")
        {
            if crate::enterprise_policy::current().blocks_cloud_polish() {
                // Only a loopback server gets this far; keep it that way.
                let client = on_device_client()?;
                let runtime = self.openai_compatible_runtime.with_client(client);
                runtime.polish(request).await
            } else {
                self.openai_compatible_runtime.polish(request).await
            }
        } else if crate::ai::catalog::runtime_kind(&request.provider_id) == Some("agent_cli") {
            self.agent_cli_runtime
                .polish_with_budget(request, remaining)
                .await
        } else {
            Err(MappedAiProviderError::new(
                AiProviderError::UnsupportedProvider,
            ))
        }
    }
}

/// Follows no redirect and uses no proxy, so text sent to this computer can't
/// be carried off it.
fn on_device_client() -> Result<reqwest::Client, MappedAiProviderError> {
    static CLIENT: std::sync::LazyLock<Option<reqwest::Client>> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .ok()
    });
    CLIENT
        .clone()
        .ok_or_else(|| MappedAiProviderError::new(AiProviderError::Network))
}

pub(crate) fn is_loopback(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

async fn wait_for_retry(
    retry_after: Duration,
    cancellation_token: &CancellationToken,
) -> Result<(), AiProviderError> {
    tokio::select! {
        _ = cancellation_token.cancelled() => Err(AiProviderError::Canceled),
        _ = tokio::time::sleep(retry_after) => Ok(()),
    }
}

fn should_retry(error: &AiProviderError) -> bool {
    matches!(
        error,
        AiProviderError::RateLimited
            | AiProviderError::ServiceUnavailable
            | AiProviderError::Network
    )
}

/// Words Polish may write for a misheard word: the user's known terms (not
/// how they may be heard, which may hold brackets of its own or be cut off at
/// the context limit) and, unless the user keeps their words, the text
/// around the cursor it may match spelling against.
fn known_words(request: &AiPolishRequest) -> String {
    static SPOKEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(&format!(
            r"(?s){}.*?(?:\)(, )|\)\z|\z)",
            regex::escape(crate::writing::SPOKEN_FORM)
        ))
        .unwrap()
    });
    let keep_words = request.prompt.contains(super::keep_words::INSTRUCTION);
    let terms = super::prompts::known_terms(&request.prompt);
    let mut words = SPOKEN.replace_all(terms, "$1").into_owned();
    if let Some(reference) = request.reference.as_ref().filter(|_| !keep_words) {
        for text in [&reference.before_cursor, &reference.selection] {
            words.push('\n');
            words.push_str(text);
        }
    }
    words
}
