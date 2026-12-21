//! Writing instructions have their own payload and acceptance criteria.
mod prompt;
mod validate;
use super::{
    contract::{AiPolishError, AiPolishRequest, RequestKind},
    error::AiProviderError,
    executor::AiExecutor,
    polish::PolishRuntime,
};
use tokio_util::sync::CancellationToken;
pub(crate) use validate::validate_command_output;

fn request(
    runtime: &PolishRuntime,
    instruction: &str,
    selection: Option<&str>,
) -> Result<AiPolishRequest, AiPolishError> {
    if instruction.trim().is_empty()
        || selection.is_some_and(|s| s.is_empty() || s.encode_utf16().count() > 12000)
    {
        return Err(AiProviderError::BadResponse.into());
    }
    Ok(AiPolishRequest {
        kind: RequestKind::Command,
        max_output_tokens: Some(4096),
        provider_id: runtime.provider.clone(),
        model_id: runtime.model.clone(),
        reasoning_level: runtime.reasoning_level.clone(),
        fast_mode: runtime.fast_mode,
        reference: None,
        indic: None,
        needs_output_language_transform: false,
        input_text: serde_json::json!({"instruction":instruction,"selection":selection})
            .to_string(),
        prompt: prompt::SYSTEM.into(),
        prompt_cache_prefix_len: None,
        timeout_ms: runtime.timeout_ms,
    })
}

impl AiExecutor {
    pub(crate) async fn command(
        &self,
        runtime: &PolishRuntime,
        instruction: &str,
        selection: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<String, AiPolishError> {
        let request = request(runtime, instruction, selection)?;
        self.execute_with_timings(request, cancel, &mut Default::default())
            .await
            .map(|response| response.output_text)
    }
}

#[test]
fn content_is_absent_from_debug_notes_and_events() {
    use super::contract::AiPolishResult;
    let runtime = PolishRuntime {
        executor: AiExecutor::new(
            reqwest::Client::new(),
            std::sync::Arc::new(|_| None),
            String::new(),
            true,
        ),
        provider: "custom".into(),
        model: "test".into(),
        fast_mode: false,
        reasoning_level: None,
        timeout_ms: 5000,
    };
    let request = request(&runtime, "instruction-canary", Some("selection-canary")).unwrap();
    let response = AiPolishResult {
        output_text: "output-canary".into(),
        provider_id: "custom".into(),
        model_id: "test".into(),
        duration_ms: 0,
        fast_mode_fallback: false,
    };
    let event = crate::product_analytics::ProductEvent::CommandModeCompleted { success: true };
    let note = crate::recording::island::Note::CommandMode {
        reason: crate::command_mode::Reason::SelectionChanged,
    };
    assert!(!format!("{request:?}{response:?}{event:?}{note:?}").contains("canary"));
    assert_eq!(
        serde_json::to_value(note).unwrap(),
        serde_json::json!({"kind":"command_mode","reason":"selection_changed"})
    );
}
