use super::{equivalent, marks_at_tokens, tokenized, Mark, Token, TokenKind, RULES, UNKNOWN};

pub struct Projection {
    pub text: String,
    pub kept: usize,
    pub reverted: usize,
}

fn trimmed_ascii_pad(gap: &str) -> Option<&str> {
    if gap.contains(['\n', '\r', '\t']) {
        return None;
    }
    Some(gap.trim_matches(' '))
}

fn safe_comma(input: &str, tokens: &[Token], i: usize, language: &str) -> bool {
    if i < 3 || tokens.len().saturating_sub(i) < 3 {
        return false;
    }
    let before = &input[tokens[i - 2].end..tokens[i - 1].start];
    let after = &input[tokens[i].end..tokens[i + 1].start];
    if trimmed_ascii_pad(before) != Some("")
        || trimmed_ascii_pad(after) != Some("")
        || tokens[i - 1..=i + 1]
            .iter()
            .any(|t| t.kind != TokenKind::Word)
    {
        return false;
    }
    let first = tokens[i].value.as_str();
    let second = tokens[i + 1].value.as_str();
    match (language, first, second) {
        ("de", "auch", "wenn") | ("de", "und", "zwar") | ("pl", "ale", _) => true,
        ("pl", "jak", "i") => {
            let first = &input[..tokens[i].start];
            let sentence_start = first.rfind(['.', '?', '!', '\n']).map_or(0, |p| p + 1);
            tokens[..i]
                .iter()
                .rev()
                .take(12)
                .take_while(|t| t.start >= sentence_start)
                .any(|t| t.value == "zarówno")
        }
        _ => false,
    }
}

fn initial_capitalization(before: &str, after: &str) -> bool {
    let Some(c) = before.chars().next() else {
        return false;
    };
    c.is_lowercase()
        && c.to_uppercase().count() == 1
        && c.to_uppercase()
            .chain(before[c.len_utf8()..].chars())
            .eq(after.chars())
}

fn punctuation_change(before: &str, after: &str, proposed: &str) -> bool {
    let (Some(a), Some(b)) = (trimmed_ascii_pad(before), trimmed_ascii_pad(after)) else {
        return false;
    };
    a.is_empty() && b == proposed
}

fn protected_exact_spelling(word: &str, protected_terms: &[String]) -> bool {
    protected_terms
        .iter()
        .any(|term| term.split_whitespace().any(|part| part == word))
}

pub(in super::super) fn project(
    input: &str,
    model: &str,
    language: &str,
    protected_terms: &[String],
) -> Option<Projection> {
    let rules = RULES
        .iter()
        .find(|r| r.language == language)
        .unwrap_or(&UNKNOWN);
    let raw = tokenized(input, rules);
    let written = tokenized(model, rules);
    if raw.is_empty()
        || raw.len() != written.len()
        || !raw
            .iter()
            .zip(&written)
            .all(|(a, b)| equivalent(a, b, rules))
    {
        return None;
    }
    let raw_marks = marks_at_tokens(input, &raw);
    let gap_commas = |text: &str, tokens: &[Token]| -> Vec<usize> {
        let ends = std::iter::once(0).chain(tokens.iter().map(|t| t.end));
        let starts = tokens
            .iter()
            .map(|t| t.start)
            .chain(std::iter::once(text.len()));
        ends.zip(starts)
            .map(|(end, start)| text[end..start].matches(',').count())
            .collect()
    };
    let removes_comma = gap_commas(input, &raw)
        .into_iter()
        .zip(gap_commas(model, &written))
        .any(|(before, after)| before > after);
    let mut result = Projection {
        text: String::with_capacity(input.len()),
        kept: 0,
        reverted: 0,
    };
    let mut pick = |before: &str, after: &str, accept: bool| {
        let changed = before != after;
        result.kept += usize::from(changed && accept);
        result.reverted += usize::from(changed && !accept);
        result.text.push_str(if accept { after } else { before });
    };
    let mut previous = (0, 0);
    for (i, (a, b)) in raw.iter().zip(&written).enumerate() {
        let bare = &input[previous.0..a.start];
        let proposed = &model[previous.1..b.start];
        pick(
            bare,
            proposed,
            !removes_comma
                && safe_comma(input, &raw, i, language)
                && punctuation_change(bare, proposed, ",")
                && proposed.ends_with(' '),
        );
        let initial = i == 0 && bare.trim().is_empty()
            || i > 0
                && raw_marks[i - 1] == Mark::End
                && bare
                    .chars()
                    .any(|c| matches!(c, '.' | '!' | '?' | '。' | '！' | '？'));
        let before = &input[a.start..a.end];
        let after = &model[b.start..b.end];
        let german_formal_pronoun = matches!(
            a.value.as_str(),
            "sie" | "ihr" | "ihre" | "ihren" | "ihrem" | "ihnen"
        );
        pick(
            before,
            after,
            initial
                && !german_formal_pronoun
                && !protected_exact_spelling(before, protected_terms)
                && a.kind == TokenKind::Word
                && b.kind == TokenKind::Word
                && initial_capitalization(before, after),
        );
        previous = (a.end, b.end);
    }
    let bare = &input[previous.0..];
    let proposed = &model[previous.1..];
    pick(
        bare,
        proposed,
        raw.last()?.kind == TokenKind::Word && punctuation_change(bare, proposed, "."),
    );
    Some(result)
}
