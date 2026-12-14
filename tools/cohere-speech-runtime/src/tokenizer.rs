pub const LANGUAGES: [&str; 14] = [
    "ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi", "zh",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenizerError {
    InvalidTokenizer,
    MissingToken,
    UnsupportedLanguage,
    InvalidTokenId,
    Decode,
}

pub struct CohereTokenizer {
    inner: tokenizers::Tokenizer,
    prompt_prefix: [u32; 5],
    languages: [u32; 14],
    pub eos: u32,
}

impl CohereTokenizer {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, TokenizerError> {
        let inner = tokenizers::Tokenizer::from_bytes(bytes)
            .map_err(|_| TokenizerError::InvalidTokenizer)?;
        let token = |text: &str| inner.token_to_id(text).ok_or(TokenizerError::MissingToken);
        let prompt_prefix = [
            token("▁")?,
            token("<|startofcontext|>")?,
            token("<|startoftranscript|>")?,
            token("<|pnc|>")?,
            token("<|verbatim|>")?,
        ];
        let mut languages = [0; 14];
        for (slot, language) in languages.iter_mut().zip(LANGUAGES) {
            *slot = token(&format!("<|{language}|>"))?;
        }
        let eos = token("<|endoftext|>")?;
        token("<pad>")?;
        Ok(Self {
            inner,
            prompt_prefix,
            languages,
            eos,
        })
    }

    pub fn prompt(&self, language: &str) -> Result<[u32; 6], TokenizerError> {
        let language = LANGUAGES
            .iter()
            .position(|candidate| *candidate == language)
            .ok_or(TokenizerError::UnsupportedLanguage)?;
        let mut prompt = [0; 6];
        prompt[..5].copy_from_slice(&self.prompt_prefix);
        prompt[5] = self.languages[language];
        Ok(prompt)
    }

    pub fn decode(&self, tokens: &[u32]) -> Result<String, TokenizerError> {
        if tokens
            .iter()
            .any(|&id| self.inner.id_to_token(id).is_none())
        {
            return Err(TokenizerError::InvalidTokenId);
        }
        self.inner
            .decode(tokens, true)
            .map(|text| trim_text(&text).to_owned())
            .map_err(|_| TokenizerError::Decode)
    }
}

fn trim_text(text: &str) -> &str {
    text.trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
}
