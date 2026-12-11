//! The tagger session: tokenizer plus the ONNX export of checkpoint f21df249,
//! whose graph ends in the calibrated softmax of both heads.
use super::text::{Word, WordProbs};
use super::tokens::{self, Failed};
use ort::{session::Session, value::Tensor};
use std::path::Path;
use tokenizers::Tokenizer;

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
        let encoded = tokens::encode(&self.tokenizer, text, words)?;
        let tokens = encoded.ids.len();
        let ids: Vec<i64> = encoded.ids.iter().map(|&id| i64::from(id)).collect();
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
        tokens::word_probs(encoded.positions, tokens, punct, case)
    }
}
