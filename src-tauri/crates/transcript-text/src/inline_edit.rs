use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// Kind of inline editing command applied during continuous dictation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineEditCommand {
    ScratchThat,
    DeleteLastSentence,
    DeleteLastWord,
    NewLine,
    NewParagraph,
    LiteralEscape,
}

/// Configuration for [`apply_inline_edits_with_options`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineEditOptions {
    /// When `true`, inline `"new line"` and `"new paragraph"` (and their
    /// `"literal ..."` escapes) are applied. Set to `false` when
    /// `spoken_punctuation` has already run upstream so breaks are never
    /// double-applied or unescaped commands re-triggered.
    pub apply_line_breaks: bool,
}

impl Default for InlineEditOptions {
    fn default() -> Self {
        Self {
            apply_line_breaks: true,
        }
    }
}

/// Undo metadata for a single inline edit applied to the transcript.
///
/// Applying `text.replace_range(removed_range.start..removed_range.start + replacement_text.len(), &removed_text)`
/// in reverse order of [`InlineEditResult::edits`] restores the previous state
/// byte-for-byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineEditRecord {
    pub command: InlineEditCommand,
    pub phrase: String,
    pub removed_range: Range<usize>,
    pub removed_text: String,
    pub replacement_text: String,
}

/// Output of applying inline editing commands, including undo history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineEditResult {
    pub text: String,
    pub edits: Vec<InlineEditRecord>,
    pub original_text: String,
}

impl InlineEditResult {
    /// True when at least one inline edit or literal unescape was applied.
    pub fn changed(&self) -> bool {
        !self.edits.is_empty()
    }

    /// Reverts the most recently applied edit and returns its record.
    pub fn undo_last(&mut self) -> Option<InlineEditRecord> {
        let record = self.edits.pop()?;
        let start = record.removed_range.start;
        let end = start + record.replacement_text.len();
        self.text.replace_range(start..end, &record.removed_text);
        Some(record)
    }

    /// Reverts all applied edits in reverse order, restoring [`Self::original_text`].
    pub fn undo_all(&mut self) {
        while self.undo_last().is_some() {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchedKind {
    ScratchThat,
    DeleteLastSentence,
    DeleteLastWord,
    NewLine,
    NewParagraph,
}

impl MatchedKind {
    fn into_command(self) -> InlineEditCommand {
        match self {
            Self::ScratchThat => InlineEditCommand::ScratchThat,
            Self::DeleteLastSentence => InlineEditCommand::DeleteLastSentence,
            Self::DeleteLastWord => InlineEditCommand::DeleteLastWord,
            Self::NewLine => InlineEditCommand::NewLine,
            Self::NewParagraph => InlineEditCommand::NewParagraph,
        }
    }

    fn is_line_break(self) -> bool {
        matches!(self, Self::NewLine | Self::NewParagraph)
    }
}

static COMMAND_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?P<literal>literal(?:[ \t]*,[ \t]*|[ \t]+))?(?P<cmd>scratch[ \t]+the[ \t]+last[ \t]+sentence|scratch[ \t]+that|delete[ \t]+the[ \t]+last[ \t]+sentence|delete[ \t]+last[ \t]+sentence|remove[ \t]+the[ \t]+last[ \t]+sentence|remove[ \t]+last[ \t]+sentence|delete[ \t]+the[ \t]+last[ \t]+word|delete[ \t]+last[ \t]+word|delete[ \t]+that[ \t]+word|new[ \t]+paragraph|new[ \t]+line)",
    )
    .expect("inline edit regex must compile")
});

const ARTICLES_AND_DETERMINERS: &[&str] = &[
    "a", "an", "the", "my", "your", "his", "her", "its", "our", "their", "this", "that", "every",
    "each", "some", "no", "another", "any",
];

const NEGATIONS: &[&str] = &[
    "not", "don't", "don’t", "didn't", "didn’t", "won't", "won’t", "can't", "can’t", "cannot",
    "never",
];

const CLOSING_PUNCTUATION: &[char] = &['"', '\'', '”', '’', ')', ']', '}', '»'];

const ABBREVIATIONS: &[&str] = &[
    "mr", "mrs", "ms", "dr", "prof", "sr", "jr", "st", "mt", "vs", "etc", "inc", "ltd", "co",
    "corp", "dept", "est", "fig", "no", "nr", "vol", "approx", "gen", "sen", "rep", "gov", "lt",
    "col", "capt", "sgt", "hon", "rev", "pres", "al", "ca", "bzw", "usw", "min", "max", "tel",
];

const COMMAND_TRAILING_MARKS: &[char] = &[',', '.', '!', '?', ';', ':'];

/// Apply inline dictation editing commands with default options.
pub fn apply_inline_edits(input: &str) -> InlineEditResult {
    apply_inline_edits_with_options(input, InlineEditOptions::default())
}

/// Apply inline dictation editing commands with explicit options.
pub fn apply_inline_edits_with_options(
    input: &str,
    options: InlineEditOptions,
) -> InlineEditResult {
    let mut working = input.to_string();
    let mut edits = Vec::new();
    let mut search_pos = 0usize;
    // Tracks the end offset in `working` where the most recent deletion landed,
    // so chained deletions ("one two scratch that scratch that") work even if
    // the first deletion reached index 0.
    let mut last_deletion_at: Option<usize> = None;

    while search_pos < working.len() {
        let Some(caps) = COMMAND_REGEX.captures_at(&working, search_pos) else {
            break;
        };
        let whole = caps.get(0).expect("group 0 present");
        let cmd_match = caps.name("cmd").expect("cmd group present");
        let literal_match = caps.name("literal");

        let outer_start = whole.start();
        let cmd_start = cmd_match.start();
        let cmd_end = cmd_match.end();
        let Some(kind) = classify_command(cmd_match.as_str()) else {
            search_pos = advance_char(&working, outer_start);
            continue;
        };

        if kind.is_line_break() && !options.apply_line_breaks {
            search_pos = advance_char(&working, outer_start);
            continue;
        }

        if !has_valid_boundaries(&working, outer_start, cmd_end)
            || is_in_protected_region(&working, outer_start, cmd_end)
        {
            search_pos = advance_char(&working, outer_start);
            continue;
        }

        if literal_match.is_some() {
            let cmd_text = working[cmd_start..cmd_end].to_string();
            let phrase = working[outer_start..cmd_end].to_string();
            let removed_text = phrase.clone();
            let removed_range = outer_start..cmd_end;
            working.replace_range(removed_range.clone(), &cmd_text);
            edits.push(InlineEditRecord {
                command: InlineEditCommand::LiteralEscape,
                phrase,
                removed_range,
                removed_text,
                replacement_text: cmd_text.clone(),
            });
            last_deletion_at = None;
            search_pos = outer_start + cmd_text.len();
            continue;
        }

        let prev_word = preceding_word(&working[..cmd_start]);
        if kind.is_line_break()
            && (working[..cmd_start].trim().is_empty()
                || prev_word
                    .as_deref()
                    .is_some_and(|w| ARTICLES_AND_DETERMINERS.contains(&w)))
        {
            search_pos = advance_char(&working, outer_start);
            continue;
        }

        if !kind.is_line_break() && prev_word.as_deref().is_some_and(|w| NEGATIONS.contains(&w)) {
            search_pos = advance_char(&working, outer_start);
            continue;
        }

        let chained_at_boundary = last_deletion_at
            .is_some_and(|pos| pos <= cmd_start && working[pos..cmd_start].trim().is_empty());

        let planned = match kind {
            MatchedKind::NewLine => plan_line_break(&working, cmd_start, cmd_end, "\n"),
            MatchedKind::NewParagraph => plan_line_break(&working, cmd_start, cmd_end, "\n\n"),
            MatchedKind::DeleteLastWord => {
                plan_delete_last_word(&working, cmd_start, cmd_end, chained_at_boundary)
            }
            MatchedKind::ScratchThat | MatchedKind::DeleteLastSentence => {
                plan_delete_sentence_or_clause(&working, cmd_start, cmd_end, chained_at_boundary)
            }
        };

        let Some((removed_range, replacement_text)) = planned else {
            search_pos = advance_char(&working, outer_start);
            continue;
        };

        let phrase = working[cmd_start..cmd_end].to_string();
        let removed_text = working[removed_range.clone()].to_string();
        let resume_at = removed_range.start + replacement_text.len();
        working.replace_range(removed_range.clone(), &replacement_text);
        edits.push(InlineEditRecord {
            command: kind.into_command(),
            phrase,
            removed_range,
            removed_text,
            replacement_text,
        });
        last_deletion_at = if kind.is_line_break() {
            None
        } else {
            Some(resume_at)
        };
        search_pos = resume_at;
    }

    InlineEditResult {
        text: working,
        edits,
        original_text: input.to_string(),
    }
}

fn advance_char(text: &str, pos: usize) -> usize {
    text.get(pos..)
        .and_then(|s| s.chars().next())
        .map_or(text.len(), |ch| pos + ch.len_utf8())
}

fn classify_command(matched: &str) -> Option<MatchedKind> {
    let normalized = matched
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    match normalized.as_str() {
        "scratch that" | "scratch the last sentence" => Some(MatchedKind::ScratchThat),
        "delete last sentence"
        | "delete the last sentence"
        | "remove last sentence"
        | "remove the last sentence" => Some(MatchedKind::DeleteLastSentence),
        "delete last word" | "delete the last word" | "delete that word" => {
            Some(MatchedKind::DeleteLastWord)
        }
        "new line" => Some(MatchedKind::NewLine),
        "new paragraph" => Some(MatchedKind::NewParagraph),
        _ => None,
    }
}

fn has_valid_boundaries(text: &str, start: usize, end: usize) -> bool {
    let left_ok = match text[..start].chars().next_back() {
        None => true,
        Some(ch) => ch.is_whitespace() || matches!(ch, '—' | '–'),
    };
    if !left_ok {
        return false;
    }

    let mut after = text[end..].chars();
    let Some(next) = after.next() else {
        return true;
    };
    if next.is_whitespace() {
        return true;
    }
    if matches!(next, '.' | ',' | '!' | '?' | ';' | ':' | '…' | '—' | '–') {
        return match after.next() {
            None => true,
            Some(following) => {
                following.is_whitespace()
                    || matches!(following, ')' | ']' | '"' | '\'' | '”' | '’' | '.')
            }
        };
    }
    false
}

fn is_in_protected_region(text: &str, start: usize, end: usize) -> bool {
    let mut offset = 0usize;
    let mut code_fence: Option<(u8, usize)> = None;

    for line in text.split('\n') {
        let line_start = offset;
        let line_end = line_start + line.len();
        offset = line_end + 1;

        let fence = line.trim_start_matches(' ');
        let fence_indent = line.len() - fence.len();
        let delimiter = fence.as_bytes().first().copied().unwrap_or_default();
        let length = if fence_indent <= 3 && matches!(delimiter, b'`' | b'~') {
            fence.bytes().take_while(|&b| b == delimiter).count()
        } else {
            0
        };
        let opens_fence = length >= 3 && (delimiter != b'`' || !fence[length..].contains('`'));

        let line_in_fence = code_fence.is_some() || opens_fence;
        if opens_fence {
            match code_fence {
                Some((open_delim, open_len))
                    if delimiter == open_delim
                        && length >= open_len
                        && fence[length..].trim().is_empty() =>
                {
                    code_fence = None;
                }
                None => code_fence = Some((delimiter, length)),
                _ => {}
            }
        }

        // Only inspect lines that overlap [start..end).
        if end <= line_start || start >= line_end {
            continue;
        }

        if line_in_fence || has_code_structure(line) {
            return true;
        }

        let rel_start = start.saturating_sub(line_start);
        let rel_end = end.min(line_end) - line_start;
        if overlaps_inline_backticks(line, rel_start, rel_end) {
            return true;
        }
    }

    false
}

fn has_code_structure(line: &str) -> bool {
    line.contains('\r')
        || line.contains('\t')
        || line.contains('\u{a0}')
        || line.contains(" = ")
        || line.contains("->")
        || line.contains("::")
        || line.contains('{')
        || line.contains('}')
}

fn overlaps_inline_backticks(line: &str, rel_start: usize, rel_end: usize) -> bool {
    let mut open_tick: Option<usize> = None;
    for (idx, ch) in line.char_indices() {
        if ch != '`' {
            continue;
        }
        match open_tick {
            None => open_tick = Some(idx),
            Some(span_start) => {
                let span_end = idx + 1;
                if rel_start < span_end && rel_end > span_start {
                    return true;
                }
                open_tick = None;
            }
        }
    }
    false
}

fn preceding_word(before: &str) -> Option<String> {
    let trimmed = before
        .trim_end_matches([' ', '\t'])
        .trim_end_matches([',', ';', ':']);
    let trimmed = trimmed.trim_end_matches([' ', '\t']);
    let last_token = trimmed.split_whitespace().next_back()?;
    let core = last_token.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '\'' && ch != '’');
    (!core.is_empty()).then(|| core.to_lowercase())
}

/// Skip horizontal whitespace, an optional single command-trailing punctuation
/// mark (`,` `.` `!` `?` `;` `:`), and any horizontal whitespace after it.
fn skip_command_tail(text: &str, cmd_end: usize) -> usize {
    let mut pos = skip_horiz_ws(text, cmd_end);
    if let Some(ch) = text[pos..].chars().next() {
        if COMMAND_TRAILING_MARKS.contains(&ch) {
            pos += ch.len_utf8();
            pos = skip_horiz_ws(text, pos);
        }
    }
    pos
}

fn skip_horiz_ws(text: &str, mut pos: usize) -> usize {
    while let Some(ch) = text[pos..].chars().next() {
        if matches!(ch, ' ' | '\t') {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    pos
}

fn plan_line_break(
    text: &str,
    cmd_start: usize,
    cmd_end: usize,
    symbol: &str,
) -> Option<(Range<usize>, String)> {
    let before_trim = text[..cmd_start].trim_end_matches([' ', '\t']);
    let replace_start = before_trim.len();
    let replace_end = skip_command_tail(text, cmd_end);
    Some((replace_start..replace_end, symbol.to_string()))
}

fn plan_delete_last_word(
    text: &str,
    cmd_start: usize,
    cmd_end: usize,
    chained_at_boundary: bool,
) -> Option<(Range<usize>, String)> {
    let after_end = skip_command_tail(text, cmd_end);
    let before_trim = text[..cmd_start].trim_end_matches([' ', '\t']);

    if before_trim.is_empty() {
        if chained_at_boundary {
            return Some((0..after_end, String::new()));
        }
        return None;
    }

    // Find the last whitespace-delimited token that contains an alphanumeric character.
    let mut word_start = None;
    let mut scan_end = before_trim.len();
    while scan_end > 0 {
        let slice = &before_trim[..scan_end];
        let trimmed = slice.trim_end_matches([' ', '\t', '\n', '\r']);
        if trimmed.is_empty() {
            break;
        }
        let tok_start = trimmed
            .rfind(|ch: char| ch.is_whitespace())
            .map_or(0, |idx| {
                idx + trimmed[idx..].chars().next().map_or(1, char::len_utf8)
            });
        let token = &trimmed[tok_start..];
        if token.chars().any(char::is_alphanumeric) {
            word_start = Some(tok_start);
            break;
        }
        scan_end = tok_start;
    }

    let Some(word_start) = word_start else {
        if chained_at_boundary {
            return Some((0..after_end, String::new()));
        }
        return None;
    };

    let before_word_trim = text[..word_start].trim_end_matches([' ', '\t']);
    let has_after_on_line = after_end < text.len() && !text[after_end..].starts_with('\n');

    if before_word_trim.is_empty() {
        return Some((0..after_end, String::new()));
    }

    let remove_start = before_word_trim.len();
    if before_word_trim.ends_with('\n') || !has_after_on_line {
        return Some((remove_start..after_end, String::new()));
    }

    if text[after_end..].starts_with(['.', ',', '!', '?', ';', ':', ')', ']']) {
        return Some((remove_start..after_end, String::new()));
    }
    if text[remove_start..word_start].starts_with(' ') {
        return Some(((remove_start + 1)..after_end, String::new()));
    }
    Some((remove_start..after_end, " ".to_string()))
}

fn plan_delete_sentence_or_clause(
    text: &str,
    cmd_start: usize,
    cmd_end: usize,
    chained_at_boundary: bool,
) -> Option<(Range<usize>, String)> {
    let mut after_end = skip_command_tail(text, cmd_end);
    let before_trim = text[..cmd_start].trim_end_matches([' ', '\t']);

    if before_trim.is_empty() {
        if chained_at_boundary {
            while text[after_end..].starts_with('\n') {
                after_end += 1;
            }
            return Some((0..after_end, String::new()));
        }
        return None;
    }

    // Determine where to search backward from for the sentence boundary:
    // If preceded immediately by `\n` or sentence-end punctuation (`.` `!` `?`),
    // step inside that preceding sentence so we remove it too.
    let search_end = if before_trim.ends_with('\n') {
        let stepped = before_trim.trim_end_matches(['\n', '\r', ' ', '\t']);
        if stepped.is_empty() {
            if chained_at_boundary {
                while text[after_end..].starts_with('\n') {
                    after_end += 1;
                }
                return Some((0..after_end, String::new()));
            }
            return None;
        }
        // If that preceding line itself ended with sentence punctuation, step past
        // the punctuation mark too so we find the boundary BEFORE that sentence.
        step_past_trailing_sentence_end(stepped)
    } else {
        step_past_trailing_sentence_end(before_trim)
    };

    let boundary = find_previous_sentence_boundary(&before_trim[..search_end]);
    let before_boundary = text[..boundary].trim_end_matches([' ', '\t']);
    let has_after = after_end < text.len();
    let after_starts_nl = text[after_end..].starts_with('\n');

    if before_boundary.is_empty() {
        let mut remove_end = after_end;
        while text[remove_end..].starts_with('\n') {
            remove_end += 1;
        }
        return Some((0..remove_end, String::new()));
    }

    if !has_after || after_starts_nl {
        let remove_start = before_boundary.trim_end_matches('\n').len();
        return Some((remove_start..after_end, String::new()));
    }

    let remove_start = before_boundary.len();
    if before_boundary.ends_with('\n') {
        return Some((remove_start..after_end, String::new()));
    }

    if text[after_end..].starts_with(['.', ',', '!', '?', ';', ':', ')', ']']) {
        return Some((remove_start..after_end, String::new()));
    }
    if text[remove_start..cmd_start].starts_with(' ') {
        return Some(((remove_start + 1)..after_end, String::new()));
    }
    Some((remove_start..after_end, " ".to_string()))
}

/// If `text` ends with a real sentence-ending token (e.g. `"speed."` or `"done!"`),
/// returns the byte offset right before its terminal `.` / `!` / `?` so searching
/// backward finds the start of that sentence rather than stopping on its own end.
fn step_past_trailing_sentence_end(text: &str) -> usize {
    let trimmed = text.trim_end_matches([' ', '\t']);
    let Some(last_tok_start) = trimmed
        .rfind(|ch: char| ch.is_whitespace())
        .map_or(Some(0), |idx| {
            Some(idx + trimmed[idx..].chars().next().map_or(1, char::len_utf8))
        })
    else {
        return trimmed.len();
    };
    let last_token = &trimmed[last_tok_start..];
    if !is_sentence_ending_token(last_token) {
        return trimmed.len();
    }
    let without_closing = last_token.trim_end_matches(CLOSING_PUNCTUATION);
    let without_mark = without_closing.trim_end_matches(['.', '!', '?']);
    last_tok_start + without_mark.len()
}

/// Returns the byte offset where the current sentence in `text` begins
/// (either `0`, right after `\n`, or right after the last sentence-ending token).
fn find_previous_sentence_boundary(text: &str) -> usize {
    let base = text.rfind('\n').map_or(0, |idx| idx + 1);
    let line = &text[base..];
    let mut scan = line.len();

    while scan > 0 {
        let slice = line[..scan].trim_end_matches([' ', '\t']);
        if slice.is_empty() {
            break;
        }
        let tok_start = slice.rfind(|ch: char| ch.is_whitespace()).map_or(0, |idx| {
            idx + slice[idx..].chars().next().map_or(1, char::len_utf8)
        });
        let token = &slice[tok_start..];
        if is_sentence_ending_token(token) {
            return base + slice.len();
        }
        scan = tok_start;
    }

    base
}

/// Mirrors `writing/format.rs::ends_sentence`: abbreviations, initials, numbers,
/// ellipses, URLs, emails, and backticked code tokens do not end a sentence.
fn is_sentence_ending_token(token: &str) -> bool {
    let trimmed = token.trim_end_matches(CLOSING_PUNCTUATION);
    if trimmed.ends_with("..") || trimmed.ends_with('…') {
        return false;
    }
    if trimmed.contains("://") || trimmed.contains('@') || trimmed.contains('`') {
        return false;
    }
    match trimmed.chars().last() {
        Some('!' | '?') => true,
        Some('.') => {
            let body = trimmed.trim_end_matches('.');
            if body.is_empty() || body.contains('.') {
                return false;
            }
            let core = split_token_core(body);
            if core.is_empty() || core.chars().all(|c| c.is_ascii_digit()) {
                return false;
            }
            if core.chars().count() == 1 && core.chars().all(char::is_alphabetic) {
                return false;
            }
            let lowercase = core.to_lowercase();
            !ABBREVIATIONS.contains(&lowercase.as_str())
        }
        _ => false,
    }
}

fn split_token_core(token: &str) -> &str {
    let Some(first) = token.char_indices().find(|(_, c)| c.is_alphanumeric()) else {
        return "";
    };
    let last = token
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_alphanumeric())
        .map(|(index, c)| index + c.len_utf8())
        .unwrap_or(token.len());
    &token[first.0..last]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(input: &str) -> String {
        apply_inline_edits(input).text
    }

    #[test]
    fn scratch_that_mid_sentence_and_after_clause() {
        assert_eq!(
            edit("send the draft to Alex scratch that send it to Sam"),
            "send it to Sam"
        );
        assert_eq!(
            edit("send the draft to Alex, scratch that, send it to Sam"),
            "send it to Sam"
        );
        assert_eq!(
            edit("we should ship Tuesday. Wait, scratch that, ship Thursday"),
            "we should ship Tuesday. ship Thursday"
        );
        assert_eq!(
            edit("we should ship Tuesday. Wait, scratch that"),
            "we should ship Tuesday."
        );
    }

    #[test]
    fn scratch_that_after_sentence_end_punctuation_removes_preceding_sentence() {
        assert_eq!(
            edit("first point is speed. scratch that second point is quality"),
            "second point is quality"
        );
        assert_eq!(
            edit("first point is speed. second point is cost. scratch that"),
            "first point is speed."
        );
        assert_eq!(
            edit("first point is speed! second point is cost? scratch that third point"),
            "first point is speed! third point"
        );
        assert_eq!(edit("first point is speed. scratch the last sentence"), "");
    }

    #[test]
    fn scratch_that_chained_and_at_start_of_utterance() {
        assert_eq!(
            edit("alpha. beta. gamma scratch that scratch that"),
            "alpha."
        );
        assert_eq!(edit("alpha. beta. scratch that, scratch that"), "");
        assert_eq!(
            edit("one two scratch that three four scratch that five"),
            "five"
        );
        assert_eq!(edit("one two scratch that scratch that"), "");

        // At start of utterance with nothing before it: safe no-op.
        assert_eq!(edit("scratch that"), "scratch that");
        assert_eq!(
            edit("Scratch that off the list"),
            "Scratch that off the list"
        );
        assert_eq!(edit("delete last sentence"), "delete last sentence");
        assert_eq!(edit("delete last word"), "delete last word");
    }

    #[test]
    fn delete_last_sentence_and_remove_last_sentence() {
        assert_eq!(edit("first point is speed. delete last sentence"), "");
        assert_eq!(
            edit("first point is speed. second point is cost. delete last sentence"),
            "first point is speed."
        );
        assert_eq!(
            edit("first point is speed. second point is cost. remove last sentence third point is quality."),
            "first point is speed. third point is quality."
        );
        assert_eq!(
            edit("Dr. Smith arrived. He left. delete last sentence"),
            "Dr. Smith arrived."
        );
        assert_eq!(edit("Dr. Smith arrived. delete last sentence"), "");
        assert_eq!(edit("The value is 3.14. delete last sentence"), "");
        assert_eq!(
            edit("Visit https://example.com/a.b now. delete last sentence"),
            ""
        );
    }

    #[test]
    fn delete_last_word_and_delete_that_word() {
        assert_eq!(edit("hello world delete last word"), "hello");
        assert_eq!(edit("hello world delete last word."), "hello");
        assert_eq!(edit("hello world delete last word there"), "hello there");
        assert_eq!(edit("hello, world, delete last word"), "hello,");
        assert_eq!(
            edit("hello, world, delete last word, there"),
            "hello, there"
        );
        assert_eq!(edit("hello delete that word"), "");
        assert_eq!(edit("hello delete that word world"), "world");
        assert_eq!(edit("hello. world delete last word"), "hello.");
        assert_eq!(edit("hello. world delete last word earth"), "hello. earth");
        assert_eq!(edit("one two delete last word delete last word"), "");
        assert_eq!(edit("I'm at Alex's delete last word"), "I'm at");
        assert_eq!(edit("call foo_bar delete last word"), "call");
        assert_eq!(edit("café résumé delete last word"), "café");
        assert_eq!(edit("আমি ভালো scratch that তুমি"), "তুমি");
    }

    #[test]
    fn inline_new_line_and_new_paragraph_with_option_gating() {
        assert_eq!(edit("line one new line line two"), "line one\nline two");
        assert_eq!(
            edit("para one new paragraph para two"),
            "para one\n\npara two"
        );
        assert_eq!(edit("line one, new line, line two"), "line one,\nline two");
        assert_eq!(
            edit("line one new line wrong words scratch that right words"),
            "line one\nright words"
        );
        // Articles/determiners and start-of-utterance stay literal.
        assert_eq!(
            edit("Add a new line to the report."),
            "Add a new line to the report."
        );
        assert_eq!(
            edit("We need a new paragraph here."),
            "We need a new paragraph here."
        );
        assert_eq!(edit("New line of products."), "New line of products.");

        // When spoken_punctuation already ran, line breaks are skipped cleanly.
        let no_breaks = InlineEditOptions {
            apply_line_breaks: false,
        };
        assert_eq!(
            apply_inline_edits_with_options("line one new line line two", no_breaks).text,
            "line one new line line two"
        );
        assert_eq!(
            apply_inline_edits_with_options(
                "line one\nline two scratch that line three",
                no_breaks
            )
            .text,
            "line one\nline three"
        );
    }

    #[test]
    fn literal_escape_preserves_command_words() {
        assert_eq!(
            edit("say literal scratch that please"),
            "say scratch that please"
        );
        assert_eq!(
            edit("say literal, scratch that please"),
            "say scratch that please"
        );
        assert_eq!(
            edit("say literal delete last word now"),
            "say delete last word now"
        );
        assert_eq!(
            edit("say literal delete last sentence now"),
            "say delete last sentence now"
        );
        assert_eq!(
            edit("line one literal new line line two"),
            "line one new line line two"
        );
        // When apply_line_breaks is false, "literal new line" is left untouched for upstream.
        assert_eq!(
            apply_inline_edits_with_options(
                "line one literal new line line two",
                InlineEditOptions {
                    apply_line_breaks: false
                }
            )
            .text,
            "line one literal new line line two"
        );
        // Non-literal hyphenated prefix does not prevent later real command.
        assert_eq!(edit("non-literal scratch that"), "");
    }

    #[test]
    fn protected_tokens_and_ordinary_prose_do_not_trigger() {
        for sample in [
            "start from scratch",
            "we had to scratch the surface of the problem",
            "do not delete that word from the file",
            "I don't delete last word",
            "never scratch that out",
            "https://example.com/scratch-that",
            "https://example.com/scratch that",
            "/tmp/delete last word/notes.txt",
            "let x = \"scratch that\"",
            "foo_scratch_that()",
            "scratchThat()",
            "scratch-that",
            "delete-last-word",
            "Run `scratch that` in terminal",
            "He said \"scratch that\" to me",
            "She wrote 'delete last word' on paper",
            "```\nhello world scratch that\n```",
            "visit scratch that.com for info",
        ] {
            let res = apply_inline_edits(sample);
            assert_eq!(res.text, sample, "unexpected edit for: {sample}");
            assert!(!res.changed(), "expected no edit records for: {sample}");
        }

        // Inline code on the same line does not block a real edit outside backticks.
        assert_eq!(
            edit("Use `foo` in code scratch that use `bar`"),
            "use `bar`"
        );
    }

    #[test]
    fn undo_records_capture_exact_originals_and_undo_step_by_step() {
        let original =
            "alpha. beta scratch that gamma delete last word delta, literal scratch that";
        let mut res = apply_inline_edits(original);
        assert_eq!(res.text, "alpha. delta, scratch that");
        assert_eq!(res.edits.len(), 3);
        assert_eq!(res.edits[0].command, InlineEditCommand::ScratchThat);
        assert_eq!(res.edits[0].removed_text, "beta scratch that ");
        assert_eq!(res.edits[1].command, InlineEditCommand::DeleteLastWord);
        assert_eq!(res.edits[1].removed_text, "gamma delete last word ");
        assert_eq!(res.edits[2].command, InlineEditCommand::LiteralEscape);
        assert_eq!(res.edits[2].removed_text, "literal scratch that");
        assert_eq!(res.edits[2].replacement_text, "scratch that");

        let undone3 = res.undo_last().expect("edit 3");
        assert_eq!(undone3.command, InlineEditCommand::LiteralEscape);
        assert_eq!(res.text, "alpha. delta, literal scratch that");

        let undone2 = res.undo_last().expect("edit 2");
        assert_eq!(undone2.command, InlineEditCommand::DeleteLastWord);
        assert_eq!(
            res.text,
            "alpha. gamma delete last word delta, literal scratch that"
        );

        let undone1 = res.undo_last().expect("edit 1");
        assert_eq!(undone1.command, InlineEditCommand::ScratchThat);
        assert_eq!(res.text, original);
        assert!(res.undo_last().is_none());
    }

    #[test]
    fn undo_all_restores_every_case() {
        for sample in [
            "send the draft to Alex scratch that send it to Sam",
            "we should ship Tuesday. Wait, scratch that, ship Thursday",
            "first point is speed. delete last sentence",
            "hello world delete last word",
            "line one new line line two",
            "para one new paragraph para two",
            "say literal scratch that and then foo bar delete last word",
            "alpha. beta. gamma scratch that scratch that",
        ] {
            let mut res = apply_inline_edits(sample);
            assert!(res.changed(), "expected edit for {sample}");
            res.undo_all();
            assert_eq!(res.text, sample, "undo_all mismatch for {sample}");
        }
    }
}
