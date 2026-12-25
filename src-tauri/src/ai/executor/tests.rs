use super::*;

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn retry_backoff_waits_and_can_be_canceled() {
    let delay = Duration::from_secs(2);
    let token = CancellationToken::new();
    let backoff = wait_for_retry(delay, &token);
    tokio::pin!(backoff);
    assert!(futures_util::poll!(&mut backoff).is_pending());
    tokio::time::advance(delay - Duration::from_millis(1)).await;
    assert!(futures_util::poll!(&mut backoff).is_pending());
    token.cancel();
    assert_eq!(
        futures_util::poll!(backoff),
        std::task::Poll::Ready(Err(AiProviderError::Canceled))
    );

    let start = Instant::now();
    assert_eq!(
        wait_for_retry(delay, &CancellationToken::new()).await,
        Ok(())
    );
    assert!((delay..=delay + Duration::from_millis(1)).contains(&start.elapsed()));
}

#[test]
fn explicit_script_conversion_uses_the_dedicated_guard() {
    use transcript_text::scripts::{IndicLanguage, IndicPolishIntent, Target};
    let rule = IndicPolishIntent {
        language: IndicLanguage::Bn,
        target: Some(Target::Romanized),
        keep_latin: true,
        terms: vec![],
    };
    let validate =
        |s: &str| validate_ai_output_with_intent(s, "আমি API ১০", false, "", Some(&rule));
    assert_eq!(validate("Ami API 10").unwrap(), "Ami API 10");
    assert!(validate("Ami API 11").is_err());
    assert!(validate("I API 10").is_err());
    assert!(validate("আমি API ১০").is_err());
}

#[test]
fn known_words_are_the_terms_and_context_never_how_terms_are_heard() {
    let prompt = super::super::prompts::build_enhancement_prompt(
        Some(&format!(
            "Voicetypr{0}voice (like sound) typer), Tauri, Kubectl{0}cube cuttle",
            crate::writing::SPOKEN_FORM
        )),
        &super::super::prompts::EnhancementOptions::default_for_ai_enabled(true),
        Some("en"),
    );
    let mut request = AiPolishRequest {
        kind: Default::default(),
        max_output_tokens: None,
        provider_id: String::new(),
        model_id: String::new(),
        reasoning_level: None,
        fast_mode: false,
        input_text: String::new(),
        reference: Some(super::super::context_reference::ContextReference {
            before_cursor: "Dear Christine".into(),
            selection: String::new(),
        }),
        indic: None,
        needs_output_language_transform: false,
        prompt,
        prompt_cache_prefix_len: None,
        timeout_ms: 0,
    };
    let words = known_words(&request);
    assert!(words.contains("Voicetypr") && words.contains("Tauri"));
    assert!(words.contains("Kubectl") && words.contains("Christine"));
    assert!(!words.contains("heard") && !words.contains("typer") && !words.contains("cuttle"));
    request
        .prompt
        .push_str(super::super::keep_words::INSTRUCTION);
    let words = known_words(&request);
    assert!(words.contains("Tauri") && !words.contains("Christine"));
    assert!(!words.contains("priority"));
}

#[test]
fn validate_strips_known_preamble_followed_by_newline() {
    let output = "Here is the fixed text:\nMeet me at 4.";
    assert_eq!(
        validate_ai_output(output, "meet me at four").unwrap(),
        "Meet me at 4."
    );
}

#[test]
fn validate_strips_markdown_fence() {
    let output = "```text\nMeet me at 4.\n```";
    assert_eq!(
        validate_ai_output(output, "meet me at four").unwrap(),
        "Meet me at 4."
    );
}

#[test]
fn validate_strips_wrapping_quotes_when_input_was_not_quoted() {
    let output = "\"Meet me at 4.\"";
    assert_eq!(
        validate_ai_output(output, "meet me at four").unwrap(),
        "Meet me at 4."
    );
}

#[test]
fn validate_preserves_wrapping_quotes_when_input_was_quoted() {
    let output = "\"Meet me at 4.\"";
    assert_eq!(
        validate_ai_output(output, "\"meet me at four\"").unwrap(),
        "\"Meet me at 4.\""
    );
}

#[test]
fn empty_question_response_keeps_bad_response_validation() {
    assert_eq!(
        validate_ai_output("   ", "could you send the draft"),
        Err(AiProviderError::BadResponse)
    );
}

#[test]
fn validate_rejects_refusal_commentary() {
    let error = validate_ai_output("I'm sorry, I can't do that.", "hello").unwrap_err();
    assert!(matches!(
        error,
        AiProviderError::OutputGuard(super::super::output_guard::OutputGuardReason::MetaReply)
    ));
}

#[test]
fn validate_keeps_identity_output_unchanged() {
    let output = "Already clean.";
    assert_eq!(validate_ai_output(output, output).unwrap(), output);
}

#[test]
fn validate_preserves_identity_output_whose_first_line_looks_like_a_preamble() {
    // Regression: an identity echo whose first line matches a known
    // preamble ("Sure") used to have that line deleted — the model
    // repeated the input verbatim, so "Sure" is user content, not a
    // model wrapper.
    let input = "Sure\nI will send it tomorrow.";
    assert_eq!(validate_ai_output(input, input).unwrap(), input);
}

#[test]
fn validate_preserves_identity_echo_delivered_in_a_markdown_fence() {
    let input = "Sure\nI will send it tomorrow.";
    let output = "```\nSure\nI will send it tomorrow.\n```";
    assert_eq!(validate_ai_output(output, input).unwrap(), input);
}

#[test]
fn validate_preserves_standalone_sure_despite_punctuation_variant() {
    // Regression: input "Sure!\n…" echoed with different punctuation
    // ("Sure:") used to normalize to the (since removed) bare "sure"
    // preamble entry and delete the user's first line.
    let input = "Sure!\nI will send it tomorrow.";
    let output = "Sure:\nI\u{2019}ll send it tomorrow.";
    assert_eq!(validate_ai_output(output, input).unwrap(), output);
}

#[test]
fn validate_preserves_sure_when_model_reflows_first_line_onto_newline() {
    // Regression: the model moved "Sure," onto its own line while
    // polishing the rest; stripping it deleted the user's opener.
    let input = "Sure, I will send it tomorrow.";
    let output = "Sure\nI\u{2019}ll send it tomorrow.";
    assert_eq!(validate_ai_output(output, input).unwrap(), output);
}

#[test]
fn validate_strips_explicit_here_is_wrapper_when_output_is_not_the_input() {
    // The preamble stripper still removes genuine explicit wrappers —
    // with or without a "Sure," lead-in — on transformed payloads.
    assert_eq!(
        validate_ai_output("Here is the fixed text:\nMeet me at 4.", "meet me at four").unwrap(),
        "Meet me at 4."
    );
    assert_eq!(
        validate_ai_output(
            "Sure, here is the polished text:\nMeet me at 4.",
            "meet me at four"
        )
        .unwrap(),
        "Meet me at 4."
    );
}

#[test]
fn validate_preserves_dictated_refusal() {
    let refusal = "I'm sorry, I can't help with that.";
    assert_eq!(validate_ai_output(refusal, refusal).unwrap(), refusal);
}

#[test]
fn validate_preserves_input_first_line_even_when_rest_is_polished() {
    // Regression: the model echoed the input's literal first line ("Sure")
    // and polished only the rest. Full-output identity equality missed
    // this — the line is input content, so it must survive.
    let input = "Sure\nI will send it tomorrow.";
    let output = "Sure\nI\u{2019}ll send it tomorrow.";
    assert_eq!(validate_ai_output(output, input).unwrap(), output);
}

#[test]
fn validate_first_line_guard_is_case_insensitive_on_echoed_preamble() {
    // A case-fiddled echo of the input's first line is still user content.
    let input = "SURE\nSend it tomorrow.";
    let output = "sure\nSend it tomorrow.";
    assert_eq!(validate_ai_output(output, input).unwrap(), output);
}

#[test]
fn sanitize_drops_control_characters_but_keeps_newline_and_tab() {
    // Cc controls (NUL, SOH, BEL, US) are stripped; \n and \t survive because
    // they are matched before the is_control() branch. A large input keeps
    // the length cap from clipping this short fixture.
    let input = "x".repeat(8192);
    let dirty = "hello\0\x01world\x07bell\ttab\nnewline\x1funit";
    let (cleaned, truncated) = sanitize_ai_output(dirty, input.len());
    assert!(!truncated);
    assert_eq!(cleaned, "helloworldbell\ttab\nnewlineunit");
}

#[test]
fn sanitize_strips_bidi_override_characters() {
    let input = "x".repeat(8192);
    // U+202E (RLO) embedded in prose — the classic Trojan-Source override —
    // is removed.
    let (cleaned, truncated) = sanitize_ai_output("ab\u{202E}cd", input.len());
    assert!(!truncated);
    assert_eq!(cleaned, "abcd");
    // The full Cf override set is stripped to nothing.
    let battery = "\u{061C}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2066}\u{2067}\u{2068}\u{2069}";
    let (cleaned, truncated) = sanitize_ai_output(battery, input.len());
    assert!(!truncated);
    assert_eq!(cleaned, "");
    // Boundary: zero-width joiner (U+200D) is load-bearing for scripts/emoji
    // and is intentionally NOT a bidi override — it must be preserved.
    let (cleaned, truncated) = sanitize_ai_output("a\u{200D}b", input.len());
    assert!(!truncated);
    assert_eq!(cleaned, "a\u{200D}b");
}

#[test]
fn sanitize_collapses_crlf_and_lone_cr_to_newline() {
    let input = "x".repeat(8192);
    // CRLF collapses to a single newline (the \n is consumed with the \r).
    let (cleaned, truncated) = sanitize_ai_output("line1\r\nline2", input.len());
    assert!(!truncated);
    assert_eq!(cleaned, "line1\nline2");
    // A lone CR becomes a newline.
    let (cleaned, truncated) = sanitize_ai_output("line1\rline2", input.len());
    assert!(!truncated);
    assert_eq!(cleaned, "line1\nline2");
    // A plain newline passes through verbatim.
    let (cleaned, truncated) = sanitize_ai_output("line1\nline2", input.len());
    assert!(!truncated);
    assert_eq!(cleaned, "line1\nline2");
}

#[test]
fn sanitize_reports_truncation_for_short_input_over_floor() {
    let input_len = 1;
    let cap = 4096;
    let overflow = "X".repeat(cap + 1);
    let (cleaned, truncated) = sanitize_ai_output(&overflow, input_len);
    assert!(truncated);
    assert_eq!(cleaned.len(), cap);
    assert_eq!(cleaned, &overflow[..cap]);
}

#[test]
fn sanitize_reports_truncation_for_much_larger_output() {
    let input_len = 8192;
    let cap = input_len * 4;
    let overflow = "X".repeat(cap * 4);
    let (cleaned, truncated) = sanitize_ai_output(&overflow, input_len);
    assert!(truncated);
    assert_eq!(cleaned.len(), cap);
    assert_eq!(cleaned, &overflow[..cap]);
}

#[test]
fn sanitize_preserves_utf8_boundary_at_multibyte_cap() {
    let input_len = 1024;
    let cap = 4096;
    let prefix = "a".repeat(cap - 1);
    let overflow = format!("{prefix}éafter");
    let (cleaned, truncated) = sanitize_ai_output(&overflow, input_len);
    assert!(truncated);
    assert_eq!(cleaned.len(), cap - 1);
    assert_eq!(cleaned, prefix);
    assert!(cleaned.is_char_boundary(cleaned.len()));
}

#[test]
fn sanitize_enforces_length_cap_relative_to_input() {
    // cap = input_byte_len * 4, floored at AI_OUTPUT_MIN_TOKEN_CAP * 4
    // (1024 * 4 = 4096). A large input makes the 4x ceiling dominate so the
    // cap is predictable; a single-byte overflow char truncates exactly to
    // it with a whole-char prefix (no multi-byte split).
    let input_len = 8192;
    let cap = input_len * 4; // 32768 > 4096 floor
    let overflow = "X".repeat(cap * 4);
    let (cleaned, truncated) = sanitize_ai_output(&overflow, input_len);
    assert!(truncated);
    assert_eq!(cleaned.len(), cap);
    assert_eq!(cleaned, &overflow[..cap]);
}
