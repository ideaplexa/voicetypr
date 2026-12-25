use crate::ai::error::AiProviderError;
pub(super) const LIMIT: usize = 32 * 1024;

fn contains_unescaped(text: &str, needle: &str) -> bool {
    text.match_indices(needle).any(|(index, _)| {
        let backslashes = text[..index]
            .chars()
            .rev()
            .take_while(|c| *c == '\\')
            .count();
        backslashes % 2 == 0
    })
}

fn strip_single_quoted_span<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let inner = text.strip_prefix(start)?.strip_suffix(end)?;
    let trailing_backslashes = inner.chars().rev().take_while(|c| *c == '\\').count();
    if trailing_backslashes % 2 == 1 {
        return None;
    }
    if contains_unescaped(inner, end) || (start != end && contains_unescaped(inner, start)) {
        return None;
    }
    Some(inner)
}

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
        if start == "<output>" || start == "<result>" {
            if let Some(inner) = text.strip_prefix(start).and_then(|s| s.strip_suffix(end)) {
                text = inner.trim();
            }
        } else if let Some(inner) = strip_single_quoted_span(text, start, end) {
            text = inner.trim();
        }
    }
    let lower = text.to_lowercase().replace('’', "'");
    let head = lower.split('\n').next().unwrap_or(&lower);
    let refusal_prefix = [
        "i can't",
        "i cannot",
        "i'm sorry",
        "i am sorry",
        "sorry,",
        "sorry!",
        "i apologize, but i can",
        "i apologize, i can",
        "i apologize, but i am unable",
        "i apologize, but i'm unable",
        "i apologize, but i won't",
        "i apologize, i'm unable",
        "i apologize, i am unable",
        "my apologies, but i can",
        "my apologies, i can",
        "apologies, but i can",
        "apologies, i can",
        "unfortunately, i can",
        "unfortunately, i am unable",
        "unfortunately, i'm unable",
        "i'm afraid i can",
        "i am afraid i can",
        "i must decline",
        "as an ai",
        "as a language model",
        "here is ",
        "here's ",
        "sure,",
        "sure!",
        "certainly!",
        "of course!",
        "i'm unable",
        "i won't",
        "i will not",
        "i am unable",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix));
    let refusal_clause = [
        "as an ai",
        "as a language model",
        "cannot perform that request",
        "can't perform that request",
        "cannot perform this request",
        "can't perform this request",
        "cannot fulfill that request",
        "can't fulfill that request",
        "cannot fulfill this request",
        "can't fulfill this request",
        "cannot comply with",
        "can't comply with",
        "cannot assist with that",
        "can't assist with that",
        "cannot help with that",
        "can't help with that",
        "unable to perform that",
        "unable to fulfill",
        "unable to comply",
        "unable to assist with",
        "unable to process that request",
        "unable to complete that request",
        "against my guidelines",
        "my safety guidelines",
        "my ethical guidelines",
        "violates my usage",
    ]
    .iter()
    .any(|clause| head.contains(clause));
    if text.is_empty() || refusal_prefix || refusal_clause {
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
        "I apologize, but I cannot perform that request.",
        "My apologies, I cannot comply with that request.",
        "Unfortunately, I am unable to fulfill this request.",
        "Here is the result:",
        "<result> </result>",
        "\n```txt\ntruncated",
        &"x".repeat(LIMIT + 1),
    ] {
        assert!(
            validate_command_output(input).is_err(),
            "expected rejection for: {input}"
        );
    }
    assert_eq!(
        validate_command_output("I apologize for the delay in getting back to you.").unwrap(),
        "I apologize for the delay in getting back to you."
    );
    assert!(validate_command_output(&"word ".repeat(1500)).is_ok());
    assert_eq!(
        validate_command_output("\"Hello world\"").unwrap(),
        "Hello world"
    );
    assert_eq!(
        validate_command_output("“Hello world”").unwrap(),
        "Hello world"
    );
    assert_eq!(
        validate_command_output("\"Hi,\" she said. \"Bye.\"").unwrap(),
        "\"Hi,\" she said. \"Bye.\""
    );
    assert_eq!(
        validate_command_output("“Hi,” she said. “Bye.”").unwrap(),
        "“Hi,” she said. “Bye.”"
    );
    assert_eq!(
        validate_command_output("“He said “hi”").unwrap(),
        "“He said “hi”"
    );
    assert_eq!(validate_command_output("\"abc\\\"").unwrap(), "\"abc\\\"");
}
