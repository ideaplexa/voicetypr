//! The tagger session: tokenizer plus the ONNX export of checkpoint f21df249,
//! whose graph ends in the calibrated softmax of both heads.
use super::text::{model_text, Word, WordProbs, CASE_CLASSES, PUNCT_CLASSES};
use ort::{session::Session, value::Tensor};
use std::path::Path;
use tokenizers::Tokenizer;

const BOS: i64 = 2;
const EOS: i64 = 1;
const MAX_TOKENS: usize = 256;

/// Loading or running the tagger failed; native detail is never kept.
#[derive(Debug)]
pub struct Failed;

pub struct Tagger {
    session: Session,
    tokenizer: Tokenizer,
}

impl Tagger {
    pub fn load(model: &Path, tokenizer: &Path, threads: usize) -> Result<Self, Failed> {
        let tokenizer = Tokenizer::from_file(tokenizer).map_err(|_| Failed)?;
        let session = Session::builder()
            .map_err(|_| Failed)?
            .with_intra_threads(threads)
            .map_err(|_| Failed)?
            .with_inter_threads(1)
            .map_err(|_| Failed)?
            .commit_from_file(model)
            .map_err(|_| Failed)?;
        Ok(Self { session, tokenizer })
    }

    /// Probabilities per word, read at the last subword that starts inside
    /// it; `None` for a word cut off by the 256-token limit.
    pub fn probabilities(
        &mut self,
        text: &str,
        words: &[Word],
    ) -> Result<Vec<Option<WordProbs>>, Failed> {
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let (joined, ends) = model_text(text, words);
        let encoding = self
            .tokenizer
            .encode(joined.as_str(), false)
            .map_err(|_| Failed)?;
        let kept = encoding.len().min(MAX_TOKENS - 2);
        let offsets = &encoding.get_offsets()[..kept];
        let mut ids = Vec::with_capacity(kept + 2);
        ids.push(BOS);
        ids.extend(encoding.get_ids()[..kept].iter().map(|&id| i64::from(id)));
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

        let tokens = ids.len();
        let input = Tensor::from_array(([1usize, tokens], ids)).map_err(|_| Failed)?;
        let outputs = self
            .session
            .run(ort::inputs!["input_ids" => input])
            .map_err(|_| Failed)?;
        let (_, punct) = outputs["punct_probs"]
            .try_extract_tensor::<f32>()
            .map_err(|_| Failed)?;
        let (_, case) = outputs["case_probs"]
            .try_extract_tensor::<f32>()
            .map_err(|_| Failed)?;
        if punct.len() != tokens * PUNCT_CLASSES || case.len() != tokens * CASE_CLASSES {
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
}
