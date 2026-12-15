use std::collections::HashSet;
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
    #[prost(int32, tag = "3", default = "1")]
    kind: i32,
}

#[derive(Message)]
struct Trainer {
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
        for p in model.pieces {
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
        })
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
    fn unknown_pieces_leave_no_text_or_word_span() {
        let tokenizer = Tokenizer {
            pieces: vec![
                Piece::Text("▁amolai".into()),
                Piece::Unknown,
                Piece::Text(",".into()),
                Piece::Text("▁bread".into()),
            ],
            normalizer: Normalizer::default(),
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
