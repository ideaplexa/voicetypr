use crate::ai::error::AiProviderError;
pub(super) const LIMIT: usize = 32 * 1024;

// Transport adapters reject length/MaxTokens finishes before returning text.
pub(crate) fn validate_command_output(raw: &str) -> Result<String, AiProviderError> {
    let bad = AiProviderError::BadResponse;
    if raw.len() > LIMIT {
        return Err(bad);
    }
    let clean: String = raw.chars().filter(|&c| {
        let bidi = matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}');
        matches!(c, '\n' | '\t') || !(c.is_control() || bidi)
    }).collect();
    let mut text = clean.trim();
    if text.starts_with("```") {
        text = text
            .split_once('\n')
            .and_then(|(_, body)| body.strip_suffix("```"))
            .ok_or(AiProviderError::BadResponse)?
            .trim();
    }
    for (start, end) in [
        ("<output>", "</output>"),
        ("<result>", "</result>"),
        ("“", "”"),
        ("\"", "\""),
    ] {
        if let Some(inner) = text.strip_prefix(start).and_then(|s| s.strip_suffix(end)) {
            text = inner.trim();
        }
    }
    let lower = text.to_lowercase().replace('’', "'");
    if text.is_empty()
        || [
            "i can't",
            "i cannot",
            "i'm sorry",
            "sorry,",
            "as an ai",
            "here is ",
            "here's ",
            "sure,",
            "sure!",
            "certainly!",
            "i'm unable",
            "i won't",
            "i am unable",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return Err(bad);
    }
    Ok(text.into())
}
#[test]
fn only_finished_text() {
    assert_eq!(
        validate_command_output("```txt\nA\u{202e}B\0\n```").unwrap(),
        "AB"
    );
    for input in [
        "",
        "\u{2066}",
        "I can’t help",
        "Here is the result:",
        "<result> </result>",
        "\n```txt\ntruncated",
        &"x".repeat(LIMIT + 1),
    ] {
        assert!(validate_command_output(input).is_err());
    }
    assert!(validate_command_output(&"word ".repeat(1500)).is_ok());
}
