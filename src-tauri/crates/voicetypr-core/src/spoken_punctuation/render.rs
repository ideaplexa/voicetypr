use super::marks::{
    ATTACHES_LEFT, CLAUSE_AND_PERIOD_MARKS, CLAUSE_MARKS, ENGINE_MARKS, OPENING_SYMBOLS, SPACES,
};
use super::matcher::{skip_following_mark, skip_spaces};
use super::types::{Command, Placement};

fn trim_trailing_spaces(out: &mut String) {
    let kept = out.trim_end_matches(SPACES).len();
    out.truncate(kept);
}

/// Remove spaces and one mark from `marks` before a symbol when the mark came
/// from the transcript at or after `copied_from`, not from a converted command.
fn drop_recognizer_mark(out: &mut String, marks: &[char], copied_from: usize) {
    trim_trailing_spaces(out);
    if out.len() > copied_from && out.ends_with(marks) {
        out.pop();
        trim_trailing_spaces(out);
    }
}

/// Remove spaces and one recognizer-added mark from `marks` before a symbol.
fn drop_preceding_mark(out: &mut String, marks: &[char]) {
    trim_trailing_spaces(out);
    if out
        .chars()
        .next_back()
        .is_some_and(|ch| marks.contains(&ch))
    {
        out.pop();
        trim_trailing_spaces(out);
    }
}

fn push_space_before_symbol(out: &mut String) {
    if out
        .chars()
        .next_back()
        .is_some_and(|ch| ch != '\n' && !OPENING_SYMBOLS.contains(&ch))
    {
        out.push(' ');
    }
}

fn push_space_before_next_word(out: &mut String, text: &str, pos: usize) {
    if text[pos..]
        .chars()
        .next()
        .is_some_and(|ch| ch != '\n' && !ATTACHES_LEFT.contains(&ch))
    {
        out.push(' ');
    }
}

/// Write `command` to `out` and return where copying the transcript resumes.
/// `out` from `copied_from` on was copied from the transcript.
pub(super) fn render(
    out: &mut String,
    text: &str,
    after: usize,
    command: &Command,
    copied_from: usize,
) -> usize {
    match command.placement {
        Placement::AfterWord => {
            // Whisper often ends a sentence on the pause before a spoken
            // mark ("müssen. Komma"): the dictated mark replaces it.
            drop_preceding_mark(out, CLAUSE_AND_PERIOD_MARKS);
            out.push_str(command.symbol);
            let pos = skip_following_mark(text, after, ENGINE_MARKS);
            push_space_before_next_word(out, text, pos);
            pos
        }
        Placement::Suffix => {
            drop_recognizer_mark(out, &[','], copied_from);
            out.push_str(command.symbol);
            let pos = skip_spaces(text, after);
            push_space_before_next_word(out, text, pos);
            pos
        }
        Placement::Break => {
            // A bare break keeps the mark before it: usually a dictated comma
            // Whisper already wrote ("Dear Anna, new paragraph"). A period
            // break ("punto y aparte") replaces it. A mark after the break
            // belongs to the previous line.
            if command.symbol.starts_with('.') {
                drop_preceding_mark(out, CLAUSE_AND_PERIOD_MARKS);
            } else {
                trim_trailing_spaces(out);
            }
            out.push_str(command.symbol);
            skip_following_mark(text, after, ENGINE_MARKS)
        }
        Placement::Opening => {
            if command.symbol.starts_with(['¿', '¡']) {
                trim_trailing_spaces(out);
            } else {
                drop_recognizer_mark(out, &[','], copied_from);
            }
            push_space_before_symbol(out);
            out.push_str(command.symbol);
            skip_following_mark(text, after, CLAUSE_AND_PERIOD_MARKS)
        }
        Placement::Closing => {
            drop_recognizer_mark(out, CLAUSE_MARKS, copied_from);
            out.push_str(command.symbol);
            let pos = skip_following_mark(text, after, &[',']);
            push_space_before_next_word(out, text, pos);
            pos
        }
        Placement::Spaced => {
            drop_preceding_mark(out, &[',']);
            push_space_before_symbol(out);
            out.push_str(command.symbol);
            let pos = skip_following_mark(text, after, &[',']);
            push_space_before_next_word(out, text, pos);
            pos
        }
        Placement::Joining => {
            drop_recognizer_mark(out, &[','], copied_from);
            out.push_str(command.symbol);
            skip_following_mark(text, after, &[','])
        }
    }
}
