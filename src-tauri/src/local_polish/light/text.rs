//! Words, rendering and the word guard for Local Light. Mirrors the frozen
//! Python tagger (labels.py, predict.py) so its measured outputs carry over.
#![cfg_attr(
    not(any(
        target_os = "macos",
        all(target_os = "windows", target_arch = "x86_64")
    )),
    allow(dead_code)
)]
use regex::Regex;
use std::sync::LazyLock;

pub const PUNCT_CLASSES: usize = 7;
pub const CASE_CLASSES: usize = 4;
const PUNCT_LABELS: [&str; PUNCT_CLASSES] = [
    "KEEP_EXISTING",
    "NONE_STRIP",
    "COMMA",
    "PERIOD",
    "QUESTION",
    "EXCLAMATION",
    "COLON_OR_SEMI",
];
const CASE_LABELS: [&str; CASE_CLASSES] = ["KEEP_AS_IS", "LOWER", "TITLE", "UPPER"];
const PUNCT_MARKS: [&str; PUNCT_CLASSES] = ["", "", ",", ".", "?", "!", ":"];
const CLOSERS: &[char] = &['"', '\'', '»', '”', '’', ')', ']', '}', '›'];
const SENTENCE_MARKS: &[char] = &[',', '.', '?', '!', ':', ';'];

static PUNCT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\p{P}$").expect("valid class"));

fn is_punct(c: char) -> bool {
    PUNCT.is_match(c.encode_utf8(&mut [0; 4]))
}

fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// A whitespace word with its attached leading and trailing marks, as byte
/// offsets into the text. A punctuation-only token joins the previous word's
/// trail (across the gap) or, before the first word, that word's lead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Word {
    pub start: usize,
    pub end: usize,
    pub core_start: usize,
    pub core_end: usize,
}

fn tokens(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split(is_space)
        .filter(|token| !token.is_empty())
        .map(move |token| (token.as_ptr() as usize - text.as_ptr() as usize, token))
}

pub fn split_words(text: &str) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let mut pending = None;
    for (at, token) in tokens(text) {
        let lead = token.len() - token.trim_start_matches(is_punct).len();
        let core_end = token.trim_end_matches(is_punct).len().max(lead);
        if lead == core_end {
            match words.last_mut() {
                Some(word) => word.end = at + token.len(),
                None => {
                    pending.get_or_insert(at);
                }
            }
            continue;
        }
        words.push(Word {
            start: pending.take().unwrap_or(at),
            end: at + token.len(),
            core_start: at + lead,
            core_end: at + core_end,
        });
    }
    words
}

/// The text the encoder reads (word spans joined by one space) and, per word,
/// the byte offset where it ends in that text.
pub fn model_text(text: &str, words: &[Word]) -> (String, Vec<usize>) {
    let mut joined = String::with_capacity(text.len());
    let mut ends = Vec::with_capacity(words.len());
    for (index, word) in words.iter().enumerate() {
        if index > 0 {
            joined.push(' ');
        }
        joined.push_str(&text[word.start..word.end]);
        ends.push(joined.len());
    }
    (joined, ends)
}

/// Calibrated class probabilities read at one word's last subword.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WordProbs {
    pub punct: [f32; PUNCT_CLASSES],
    pub case: [f32; CASE_CLASSES],
}

/// Per class, a threshold per language and an optional default. A class with
/// no threshold for the take's language is never applied.
pub struct Thresholds(Vec<(String, Vec<(String, f64)>)>);

impl Thresholds {
    pub fn parse(json: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(json).ok()?;
        let classes = value.get("thresholds")?.as_object()?;
        let mut parsed = Vec::with_capacity(classes.len());
        for (class, groups) in classes {
            let groups = groups
                .as_object()?
                .iter()
                .map(|(group, value)| Some((group.clone(), value.as_f64()?)))
                .collect::<Option<Vec<_>>>()?;
            parsed.push((class.clone(), groups));
        }
        Some(Self(parsed))
    }

    fn get(&self, class: &str, group: &str) -> Option<f64> {
        let (_, groups) = self.0.iter().find(|(name, _)| name == class)?;
        let lookup = |key: &str| groups.iter().find(|(name, _)| name == key).map(|(_, t)| *t);
        lookup(group).or_else(|| lookup("*"))
    }
}

/// The frozen outputs were rendered from probabilities rounded to six places.
fn rounded(probability: f32) -> f64 {
    format!("{:.6}", f64::from(probability))
        .parse()
        .unwrap_or(f64::NAN)
}

fn chosen(probs: &[f32], labels: &[&str], thresholds: &Thresholds, group: &str) -> usize {
    let mut best = 1;
    for (class, &probability) in probs.iter().enumerate().skip(2) {
        if rounded(probability) > rounded(probs[best]) {
            best = class;
        }
    }
    match thresholds.get(labels[best], group) {
        Some(threshold) if rounded(probs[best]) >= threshold => best,
        _ => 0,
    }
}

fn title(core: &str) -> String {
    let mut chars = core.chars();
    chars.next().map_or_else(String::new, |first| {
        first
            .to_uppercase()
            .chain(chars.as_str().to_lowercase().chars())
            .collect()
    })
}

fn cased(core: &str, class: usize) -> String {
    match class {
        1 => core.to_lowercase(),
        2 => title(core),
        3 => core.to_uppercase(),
        _ => core.to_owned(),
    }
}

fn marked(trail: &str, class: usize) -> String {
    if class == 0 {
        return trail.to_owned();
    }
    let mut out: String = trail.chars().filter(|c| CLOSERS.contains(c)).collect();
    out.push_str(PUNCT_MARKS[class]);
    out
}

/// The language group a threshold is keyed by: the primary subtag.
pub fn group(language: Option<&str>) -> String {
    language
        .unwrap_or_default()
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// A spelling the user chose, a mixed-case or all-caps word, or one with
/// digits or symbols keeps its letter case.
fn case_locked(core: &str, protected: &[String]) -> bool {
    core.chars().skip(1).any(char::is_uppercase)
        || core
            .chars()
            .any(|c| c.is_numeric() || !(c.is_alphabetic() || is_punct(c)))
        || core.contains(['@', '/', '\\', '_', '#'])
        || protected.iter().any(|term| {
            term.split(is_space)
                .any(|word| word.trim_matches(is_punct) == core)
        })
}

/// Rebuilds `text` applying, per word, the top non-keep class of each head
/// whose probability reaches its threshold. Spacing outside edited words is kept.
pub fn render(
    text: &str,
    words: &[Word],
    probs: &[Option<WordProbs>],
    thresholds: &Thresholds,
    group: &str,
    protected: &[String],
) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut cursor = 0;
    for (word, probs) in words.iter().zip(probs) {
        out.push_str(&text[cursor..word.core_start]);
        let core = &text[word.core_start..word.core_end];
        let trail = &text[word.core_end..word.end];
        match probs {
            Some(probs) => {
                if case_locked(core, protected) {
                    out.push_str(core);
                } else {
                    out.push_str(&cased(
                        core,
                        chosen(&probs.case, &CASE_LABELS, thresholds, group),
                    ));
                }
                out.push_str(&marked(
                    trail,
                    chosen(&probs.punct, &PUNCT_LABELS, thresholds, group),
                ));
            }
            None => {
                out.push_str(core);
                out.push_str(trail);
            }
        }
        cursor = word.end;
    }
    out.push_str(&text[cursor..]);
    out
}

#[derive(Debug, PartialEq, Eq)]
enum Item {
    Word(String),
    Line,
}

fn words_and_lines(text: &str) -> Vec<Item> {
    let mut items = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            items.push(Item::Line);
        }
        for (_, token) in tokens(line) {
            let core = token.trim_matches(is_punct);
            let at = token.len() - token.trim_start_matches(is_punct).len();
            let lead = &token[..at];
            let trail = &token[at + core.len()..];
            let marks = |marks: &str| -> String {
                marks
                    .chars()
                    .filter(|c| !SENTENCE_MARKS.contains(c))
                    .collect()
            };
            let word = format!("{}{}{}", marks(lead), core.to_lowercase(), marks(trail));
            if !word.is_empty() {
                items.push(Item::Word(word));
            }
        }
    }
    items
}

/// True when `candidate` has the same words, in order and on the same lines,
/// as `formatted`: only letter case and the sentence marks around words
/// (, . ? ! : ;) may differ.
pub fn same_words(formatted: &str, candidate: &str) -> bool {
    words_and_lines(formatted) == words_and_lines(candidate)
}
