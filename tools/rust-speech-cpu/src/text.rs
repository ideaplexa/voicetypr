use std::collections::HashSet;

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

    pub(crate) fn decode(&self, ids: &[u32]) -> Result<String, ()> {
        let mut out = String::new();
        let mut bytes = Vec::new();
        let mut consumed_prefix = false;
        for &id in ids {
            if id == TDT_BLANK {
                continue;
            }
            let piece = self.pieces.get(id as usize).ok_or(())?;
            match piece {
                Piece::Byte(byte) => {
                    bytes.push(*byte);
                    continue;
                }
                Piece::Unknown => continue,
                _ => (),
            }
            flush_bytes(&mut bytes, &mut out);
            match piece {
                Piece::Text(s) => {
                    let mut text = s.as_str();
                    if out.is_empty()
                        && !consumed_prefix
                        && (self.normalizer.add_dummy_prefix
                            || self.normalizer.remove_extra_whitespaces)
                    {
                        if let Some(rest) = text.strip_prefix(SPACE) {
                            consumed_prefix = !self.normalizer.remove_extra_whitespaces;
                            text = rest;
                        }
                    }
                    for (i, part) in text.split(SPACE).enumerate() {
                        if i != 0 {
                            out.push(' ');
                        }
                        out.push_str(part);
                    }
                }
                Piece::Control => (),
                Piece::Unknown | Piece::Byte(_) => unreachable!(),
            }
        }
        flush_bytes(&mut bytes, &mut out);
        Ok(out)
    }
}

fn flush_bytes(bytes: &mut Vec<u8>, out: &mut String) {
    for chunk in bytes.utf8_chunks() {
        out.push_str(chunk.valid());
        for _ in chunk.invalid() {
            out.push(char::REPLACEMENT_CHARACTER);
        }
    }
    bytes.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_pieces_are_dropped_from_text() {
        let tokenizer = Tokenizer {
            pieces: vec![
                Piece::Text("\u{2581}amolai".into()),
                Piece::Unknown,
                Piece::Text(",".into()),
                Piece::Text("\u{2581}bread".into()),
            ],
            normalizer: Normalizer::default(),
        };
        assert_eq!(
            tokenizer.decode(&[1, 0, 1, 2, 1, 3, 1]).unwrap(),
            "amolai, bread"
        );
        assert_eq!(tokenizer.decode(&[1, 1]).unwrap(), "");
    }
}
