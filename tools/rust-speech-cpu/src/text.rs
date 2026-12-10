use std::collections::{HashMap, HashSet};
use std::ops::Range;

use prost::Message;

const TDT_BLANK: u32 = 8192;
const SPACE: char = '\u{2581}';

#[derive(Message)]
struct ModelProto {
    #[prost(message, repeated, tag = "1")]
    pieces: Vec<PieceProto>,
    #[prost(message, optional, tag = "2")]
    trainer: Option<Trainer>,
    #[prost(message, optional, tag = "3")]
    normalizer: Option<Normalizer>,
    #[prost(message, optional, tag = "5")]
    denormalizer: Option<Normalizer>,
}

#[derive(Message)]
struct PieceProto {
    #[prost(string, tag = "1")]
    text: String,
    #[prost(float, tag = "2")]
    score: f32,
    #[prost(int32, tag = "3", default = "1")]
    kind: i32,
}

#[derive(Message)]
struct Trainer {
    #[prost(int32, tag = "3", default = "1")]
    model_type: i32,
    #[prost(bool, tag = "35")]
    byte_fallback: bool,
}

#[derive(Message)]
struct Normalizer {
    #[prost(bool, tag = "3", default = "true")]
    add_dummy_prefix: bool,
    #[prost(bool, tag = "4", default = "true")]
    remove_extra_whitespaces: bool,
}

enum Piece {
    Text(String),
    Unknown,
    Control,
    Byte(u8),
}

pub(crate) struct Tokenizer {
    pieces: Vec<Piece>,
    normalizer: Normalizer,
    encoder: Encoder,
}

#[derive(Default)]
struct Encoder {
    text: HashMap<String, (u32, f32)>,
    user: HashMap<String, u32>,
    max_user_chars: usize,
    bytes: Vec<Option<u32>>,
    max_chars: usize,
    bpe: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WordSpan {
    pub byte_range: Range<usize>,
    pub start_frame: i64,
    pub end_frame: i64,
}

type FrameSpan = (i64, i64);

#[derive(Default)]
struct AlignedText {
    text: String,
    words: Vec<WordSpan>,
    in_word: bool,
}

impl AlignedText {
    fn push(&mut self, ch: char, (start_frame, end_frame): FrameSpan) {
        let start = self.text.len();
        self.text.push(ch);
        let end = self.text.len();
        if ch.is_whitespace() {
            self.in_word = false;
        } else if let Some(word) = self.words.last_mut().filter(|_| self.in_word) {
            word.byte_range.end = end;
            word.end_frame = word.end_frame.max(end_frame);
        } else {
            self.in_word = true;
            self.words.push(WordSpan {
                byte_range: start..end,
                start_frame,
                end_frame,
            });
        }
    }
}

impl Tokenizer {
    pub(crate) fn load(bytes: &[u8]) -> Result<Self, ()> {
        let model = ModelProto::decode(bytes).map_err(|_| ())?;
        if model.pieces.is_empty()
            || model.pieces.len() > TDT_BLANK as usize
            || model.denormalizer.is_some()
        {
            return Err(());
        }
        let trainer = model.trainer.unwrap_or_default();
        let mut names = HashSet::new();
        let mut has_unk = false;
        let mut has_byte = [false; 256];
        for p in &model.pieces {
            if p.text.is_empty() || !names.insert(&p.text) {
                return Err(());
            }
        }
        let mut pieces = Vec::with_capacity(model.pieces.len());
        let mut encoder = Encoder {
            bytes: vec![None; 256],
            bpe: trainer.model_type == 2,
            ..Encoder::default()
        };
        for (id, p) in model.pieces.into_iter().enumerate() {
            if p.kind == 1 && p.score.is_finite() {
                encoder.max_chars = encoder.max_chars.max(p.text.chars().count());
                encoder.text.insert(p.text.clone(), (id as u32, p.score));
            }
            if p.kind == 4 {
                encoder.max_user_chars = encoder.max_user_chars.max(p.text.chars().count());
                encoder.user.insert(p.text.clone(), id as u32);
            }
            pieces.push(match p.kind {
                1 | 4 | 5 => Piece::Text(p.text),
                2 if !has_unk => {
                    has_unk = true;
                    Piece::Unknown
                }
                3 => Piece::Control,
                6 if trainer.byte_fallback => {
                    let hex = p.text.strip_prefix("<0x").and_then(|s| s.strip_suffix('>'));
                    let hex = hex
                        .filter(|s| {
                            s.len() == 2
                                && s.bytes()
                                    .all(|c| c.is_ascii_digit() || (b'A'..=b'F').contains(&c))
                        })
                        .ok_or(())?;
                    let byte = u8::from_str_radix(hex, 16).map_err(|_| ())?;
                    has_byte[usize::from(byte)] = true;
                    encoder.bytes[usize::from(byte)] = Some(id as u32);
                    Piece::Byte(byte)
                }
                _ => return Err(()),
            });
        }
        if !has_unk || (trainer.byte_fallback && !has_byte.iter().all(|&v| v)) {
            return Err(());
        }
        Ok(Self {
            pieces,
            normalizer: model.normalizer.unwrap_or_default(),
            encoder,
        })
    }

    /// The pieces SentencePiece would spell one phrase with at the start of a
    /// word: BPE merges for BPE models, unigram Viterbi otherwise. Characters
    /// with no piece fall back to byte pieces; `None` when the phrase is empty
    /// or cannot be spelled.
    pub(crate) fn encode(&self, phrase: &str) -> Option<Vec<u32>> {
        let mut text = String::new();
        for word in phrase.split_whitespace() {
            if !text.is_empty() || self.normalizer.add_dummy_prefix {
                text.push(SPACE);
            }
            text.push_str(word);
        }
        if text.is_empty() || text.chars().all(|c| c == SPACE) {
            return None;
        }
        if self.encoder.bpe {
            self.encode_bpe(&text)
        } else {
            self.encode_unigram(&text)
        }
    }

    /// Longest user-defined piece at the start of `text`, in characters.
    fn user_prefix(&self, text: &str) -> Option<(usize, u32)> {
        let ends: Vec<usize> = text
            .char_indices()
            .skip(1)
            .map(|(at, _)| at)
            .chain([text.len()])
            .take(self.encoder.max_user_chars)
            .collect();
        ends.iter()
            .enumerate()
            .rev()
            .find_map(|(n, &end)| self.encoder.user.get(&text[..end]).map(|&id| (n + 1, id)))
    }

    /// SentencePiece BPE: user-defined pieces (Parakeet's digits) are frozen
    /// whole symbols; the rest starts from characters and keeps merging the
    /// adjacent pair whose joined piece scores highest (leftmost on ties).
    fn encode_bpe(&self, text: &str) -> Option<Vec<u32>> {
        let mut symbols: Vec<String> = Vec::new();
        let mut frozen: Vec<Option<u32>> = Vec::new();
        let mut rest = text;
        while let Some(first) = rest.chars().next() {
            let (len, id) = match self.user_prefix(rest) {
                Some((chars, id)) => (
                    rest.char_indices()
                        .nth(chars)
                        .map_or(rest.len(), |(at, _)| at),
                    Some(id),
                ),
                None => (first.len_utf8(), None),
            };
            symbols.push(rest[..len].to_owned());
            frozen.push(id);
            rest = &rest[len..];
        }
        let mut joined = String::new();
        loop {
            let mut best: Option<(f32, usize)> = None;
            for i in 0..symbols.len().saturating_sub(1) {
                if frozen[i].is_some() || frozen[i + 1].is_some() {
                    continue;
                }
                joined.clear();
                joined.push_str(&symbols[i]);
                joined.push_str(&symbols[i + 1]);
                if let Some(&(_, score)) = self.encoder.text.get(joined.as_str()) {
                    if best.is_none_or(|(s, _)| score > s) {
                        best = Some((score, i));
                    }
                }
            }
            let Some((_, i)) = best else { break };
            let right = symbols.remove(i + 1);
            frozen.remove(i + 1);
            symbols[i].push_str(&right);
        }
        let mut ids = Vec::with_capacity(symbols.len());
        for (symbol, frozen) in symbols.iter().zip(frozen) {
            if let Some(id) = frozen {
                ids.push(id);
                continue;
            }
            match self.encoder.text.get(symbol.as_str()) {
                Some(&(id, _)) => ids.push(id),
                None => {
                    for byte in symbol.bytes() {
                        ids.push(self.encoder.bytes[usize::from(byte)]?);
                    }
                }
            }
        }
        Some(ids)
    }

    fn encode_unigram(&self, text: &str) -> Option<Vec<u32>> {
        const BYTE_PENALTY: f32 = -1.0e3;
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let n = chars.len();
        let offset = |i: usize| chars.get(i).map_or(text.len(), |&(at, _)| at);
        let mut best: Vec<(f32, usize, Option<u32>)> = vec![(f32::NEG_INFINITY, 0, None); n + 1];
        best[0].0 = 0.0;
        for start in 0..n {
            let base = best[start].0;
            if base == f32::NEG_INFINITY {
                continue;
            }
            let mut matched_single = false;
            for len in 1..=self.encoder.max_chars.min(n - start) {
                let piece = &text[offset(start)..offset(start + len)];
                if let Some(&(id, score)) = self.encoder.text.get(piece) {
                    matched_single |= len == 1;
                    let total = base + score;
                    if total > best[start + len].0 {
                        best[start + len] = (total, start, Some(id));
                    }
                }
            }
            if !matched_single {
                let bytes = chars[start].1.len_utf8();
                let total = base + BYTE_PENALTY * bytes as f32;
                if total > best[start + 1].0 {
                    best[start + 1] = (total, start, None);
                }
            }
        }
        if best[n].0 == f32::NEG_INFINITY {
            return None;
        }
        let mut ids = Vec::new();
        let mut at = n;
        while at > 0 {
            let (_, from, id) = best[at];
            match id {
                Some(id) => ids.push(id),
                None => {
                    let mut buf = [0u8; 4];
                    for &b in chars[from].1.encode_utf8(&mut buf).as_bytes().iter().rev() {
                        ids.push(self.encoder.bytes[usize::from(b)]?);
                    }
                }
            }
            at = from;
        }
        ids.reverse();
        Some(ids)
    }

    /// Per token id: true when the piece starts a new word or is not part of
    /// a word (punctuation, apostrophe suffixes, control and unknown pieces).
    pub(crate) fn word_boundaries(&self) -> Vec<bool> {
        self.pieces
            .iter()
            .map(|piece| match piece {
                Piece::Text(s) => s
                    .chars()
                    .next()
                    .is_none_or(|c| c == SPACE || c == '\'' || !c.is_alphanumeric()),
                Piece::Byte(_) => false,
                Piece::Unknown | Piece::Control => true,
            })
            .collect()
    }

    pub(crate) fn starts_word(&self, id: u32) -> bool {
        matches!(self.pieces.get(id as usize), Some(Piece::Text(s)) if s.starts_with(SPACE))
    }

    pub(crate) fn decode(
        &self,
        ids: &[u32],
        spans: &[FrameSpan],
    ) -> Result<(String, Vec<WordSpan>), ()> {
        if ids.len() != spans.len() {
            return Err(());
        }
        let mut out = AlignedText::default();
        let mut bytes = Vec::new();
        let mut byte_spans = Vec::new();
        let mut consumed_prefix = false;
        for (&id, &span) in ids.iter().zip(spans) {
            if id == TDT_BLANK {
                continue;
            }
            let piece = self.pieces.get(id as usize).ok_or(())?;
            if let Piece::Byte(byte) = piece {
                bytes.push(*byte);
                byte_spans.push(span);
                continue;
            }
            flush_bytes(&mut bytes, &mut byte_spans, &mut out);
            match piece {
                Piece::Text(s) => {
                    let mut text = s.as_str();
                    if out.text.is_empty()
                        && !consumed_prefix
                        && (self.normalizer.add_dummy_prefix
                            || self.normalizer.remove_extra_whitespaces)
                    {
                        if let Some(rest) = text.strip_prefix(SPACE) {
                            consumed_prefix = !self.normalizer.remove_extra_whitespaces;
                            text = rest;
                        }
                    }
                    for ch in text.chars() {
                        out.push(if ch == SPACE { ' ' } else { ch }, span);
                    }
                }
                Piece::Unknown | Piece::Control => (),
                Piece::Byte(_) => unreachable!(),
            }
        }
        flush_bytes(&mut bytes, &mut byte_spans, &mut out);
        Ok((out.text, out.words))
    }
}

fn flush_bytes(bytes: &mut Vec<u8>, spans: &mut Vec<FrameSpan>, out: &mut AlignedText) {
    let mut at = 0;
    for chunk in bytes.utf8_chunks() {
        for ch in chunk.valid().chars() {
            let end = at + ch.len_utf8();
            out.push(ch, (spans[at].0, spans[end - 1].1));
            at = end;
        }
        for _ in chunk.invalid() {
            out.push(char::REPLACEMENT_CHARACTER, spans[at]);
            at += 1;
        }
    }
    bytes.clear();
    spans.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_spans_follow_emitted_pieces_including_split_utf8_and_zero_advance() {
        let tokenizer = Tokenizer {
            pieces: vec![
                Piece::Text("▁ca".into()),
                Piece::Text("f".into()),
                Piece::Byte(0xc3),
                Piece::Byte(0xa9),
                Piece::Control,
                Piece::Text("▁works,▁too".into()),
            ],
            normalizer: Normalizer::default(),
            encoder: Encoder::default(),
        };
        let (text, words) = tokenizer
            .decode(
                &[0, 1, 2, 3, 4, 5],
                &[(2, 2), (2, 3), (3, 4), (4, 6), (6, 8), (8, 8)],
            )
            .unwrap();
        assert_eq!(text, "café works, too");
        let words: Vec<_> = words
            .into_iter()
            .map(|w| (&text[w.byte_range], w.start_frame, w.end_frame))
            .collect();
        assert_eq!(words, [("café", 2, 6), ("works,", 8, 8), ("too", 8, 8)]);
    }

    #[test]
    fn bpe_keeps_user_defined_digits_whole_and_unmerged() {
        let mut encoder = Encoder {
            bytes: vec![None; 256],
            bpe: true,
            max_user_chars: 1,
            ..Encoder::default()
        };
        for (id, (piece, score)) in [("▁", -1.0), ("▁v", -2.0), ("v2", 5.0), ("2", -0.5)]
            .into_iter()
            .enumerate()
        {
            encoder.text.insert(piece.into(), (id as u32, score));
        }
        for (id, digit) in [(4, "2"), (5, "0")] {
            encoder.user.insert(digit.into(), id);
        }
        let tokenizer = Tokenizer {
            pieces: ["▁", "▁v", "v2", "2", "2", "0"]
                .into_iter()
                .map(|p| Piece::Text(p.into()))
                .collect(),
            normalizer: Normalizer::default(),
            encoder,
        };
        assert_eq!(tokenizer.encode("v20"), Some(vec![1, 4, 5]));
        assert_eq!(tokenizer.encode("v2 2"), Some(vec![1, 4, 0, 4]));
    }

    #[test]
    fn encode_takes_the_best_scoring_spelling_with_byte_fallback() {
        let text = |s: &str| Piece::Text(s.into());
        let mut pieces = vec![
            text("▁Vo"),
            text("ice"),
            text("▁Voice"),
            text("ty"),
            text("pr"),
            text("▁"),
            text(","),
        ];
        let mut encoder = Encoder {
            bytes: vec![None; 256],
            max_chars: 6,
            ..Encoder::default()
        };
        for (id, (piece, score)) in [
            ("▁Vo", -3.0),
            ("ice", -3.0),
            ("▁Voice", -4.0),
            ("ty", -2.0),
            ("pr", -2.0),
            ("▁", -1.0),
            (",", -1.0),
        ]
        .into_iter()
        .enumerate()
        {
            encoder.text.insert(piece.into(), (id as u32, score));
        }
        for byte in [0xc3u8, 0xa9] {
            encoder.bytes[usize::from(byte)] = Some(pieces.len() as u32);
            pieces.push(Piece::Byte(byte));
        }
        let tokenizer = Tokenizer {
            pieces,
            normalizer: Normalizer::default(),
            encoder,
        };
        assert_eq!(tokenizer.encode("  Voicetypr "), Some(vec![2, 3, 4]));
        assert_eq!(tokenizer.encode("Voice é"), Some(vec![2, 5, 7, 8]));
        assert_eq!(tokenizer.encode(" \t "), None);
        assert_eq!(tokenizer.encode("Voiceq"), None);
        assert!(tokenizer.starts_word(2) && !tokenizer.starts_word(3));
        assert_eq!(
            tokenizer.word_boundaries(),
            [true, false, true, false, false, true, true, false, false]
        );
    }

    #[test]
    fn unknown_pieces_leave_no_text_or_word_span() {
        let tokenizer = Tokenizer {
            pieces: vec![
                Piece::Text("▁amolai".into()),
                Piece::Unknown,
                Piece::Text(",".into()),
                Piece::Text("▁bread".into()),
            ],
            normalizer: Normalizer::default(),
            encoder: Encoder::default(),
        };
        let (text, words) = tokenizer
            .decode(
                &[0, 1, 2, 1, 3, 1],
                &[(0, 2), (2, 3), (3, 4), (4, 5), (5, 7), (7, 9)],
            )
            .unwrap();
        assert_eq!(text, "amolai, bread");
        let words: Vec<_> = words
            .into_iter()
            .map(|w| (&text[w.byte_range], w.start_frame, w.end_frame))
            .collect();
        assert_eq!(words, [("amolai,", 0, 4), ("bread", 5, 7)]);
    }
}
