//! Token ids for the tagger, and per-word probabilities from its per-token
//! outputs; shared by the ONNX (Windows) and Core ML (macOS) engines.
use super::text::{model_text, Word, WordProbs, CASE_CLASSES, PUNCT_CLASSES};
use tokenizers::Tokenizer;

const BOS: u32 = 2;
const EOS: u32 = 1;
const MAX_TOKENS: usize = 256;

/// Tokenizing or reading the tagger's output failed; native detail is never kept.
#[derive(Debug)]
pub struct Failed;

pub struct Encoded {
    pub ids: Vec<u32>,
    /// Per word, its last subword that starts inside it; `None` for a word
    /// cut off by the 256-token limit.
    pub positions: Vec<Option<usize>>,
}

pub fn encode(tokenizer: &Tokenizer, text: &str, words: &[Word]) -> Result<Encoded, Failed> {
    let (joined, ends) = model_text(text, words);
    let encoding = tokenizer
        .encode(joined.as_str(), false)
        .map_err(|_| Failed)?;
    let kept = encoding.len().min(MAX_TOKENS - 2);
    let offsets = &encoding.get_offsets()[..kept];
    let mut ids = Vec::with_capacity(kept + 2);
    ids.push(BOS);
    ids.extend_from_slice(&encoding.get_ids()[..kept]);
    ids.push(EOS);

    let mut positions = Vec::with_capacity(ends.len());
    let mut next = 0;
    for end in ends {
        let mut last = None;
        while next < kept && offsets[next].0 < end {
            next += 1;
            last = Some(next);
        }
        positions.push(last);
    }
    Ok(Encoded { ids, positions })
}

/// Each word's probabilities, read from row-major `[tokens, classes]` outputs.
pub fn word_probs(
    positions: Vec<Option<usize>>,
    tokens: usize,
    punct: &[f32],
    case: &[f32],
) -> Result<Vec<Option<WordProbs>>, Failed> {
    if punct.len() != tokens * PUNCT_CLASSES || case.len() != tokens * CASE_CLASSES {
        return Err(Failed);
    }
    if positions.iter().flatten().any(|&at| at >= tokens) {
        return Err(Failed);
    }
    Ok(positions
        .into_iter()
        .map(|position| {
            position.map(|at| WordProbs {
                punct: std::array::from_fn(|class| punct[at * PUNCT_CLASSES + class]),
                case: std::array::from_fn(|class| case[at * CASE_CLASSES + class]),
            })
        })
        .collect())
}
