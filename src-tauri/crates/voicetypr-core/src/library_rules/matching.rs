pub(super) fn is_boundary_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

pub(super) fn candidate_has_boundaries(text: &str, start: usize, end: usize) -> bool {
    let left_ok = text[..start]
        .chars()
        .last()
        .map(|ch| !is_boundary_word_char(ch))
        .unwrap_or(true);
    let right_ok = text[end..]
        .chars()
        .next()
        .map(|ch| !is_boundary_word_char(ch))
        .unwrap_or(true);
    left_ok && right_ok
}

pub(super) fn span_in_protected_token(text: &str, start: usize, end: usize) -> bool {
    let token_start = text[..start]
        .char_indices()
        .rev()
        .find_map(|(index, ch)| ch.is_whitespace().then_some(index + ch.len_utf8()))
        .unwrap_or(0);
    let token_end = text[end..]
        .char_indices()
        .find_map(|(index, ch)| ch.is_whitespace().then_some(end + index))
        .unwrap_or(text.len());
    let token = &text[token_start..token_end];

    token.contains("://")
        || token
            .match_indices('@')
            .any(|(index, _)| index > 0 && index + 1 < token.len())
}
