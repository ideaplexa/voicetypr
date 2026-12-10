use crate::text::Tokenizer;

/// Most words one vocabulary may hold.
pub const MAX_VOCABULARY_WORDS: usize = 2_000;
const MAX_PHRASE_TOKENS: usize = 48;
const MAX_PHRASE_BYTES: usize = 200;

/// Shallow-fusion settings for [\`crate::Model::transcribe_compact_biased\`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiasOptions {
    /// Log-probability credit for each token that extends a vocabulary match.
    pub token_bonus: f32,
    /// A boosted token must have at least this log-probability on its own.
    pub acoustic_floor: f32,
    /// Most vocabulary matches followed at the same time beside the plain path.
    pub max_branches: u8,
}

impl Default for BiasOptions {
    fn default() -> Self {
        Self {
            token_bonus: 4.0,
            acoustic_floor: -4.0,
            max_branches: 2,
        }
    }
}

impl BiasOptions {
    pub(crate) fn valid(&self) -> bool {
        self.token_bonus.is_finite()
            && (0.0..=20.0).contains(&self.token_bonus)
            && self.acoustic_floor.is_finite()
            && self.acoustic_floor <= 0.0
            && (1..=8).contains(&self.max_branches)
    }
}

/// Content-free counters from one biased decode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BiasStats {
    pub branches_started: u32,
    pub branches_accepted: u32,
    pub branch_steps: u32,
}

#[derive(Debug, Default)]
struct Node {
    children: Vec<(u32, u32)>,
    terminal: bool,
}

/// A prefix trie over the model's token ids, compiled from a word list.
/// It keeps no text, only token ids.
#[derive(Debug)]
pub struct Vocabulary {
    nodes: Vec<Node>,
    word_end: Vec<bool>,
    words: usize,
    skipped: usize,
}

impl Default for Vocabulary {
    fn default() -> Self {
        Self {
            nodes: vec![Node::default()],
            word_end: Vec::new(),
            words: 0,
            skipped: 0,
        }
    }
}

pub(crate) const ROOT: u32 = 0;

impl Vocabulary {
    pub(crate) fn compile<S: AsRef<str>>(tokenizer: &Tokenizer, words: &[S]) -> Self {
        let mut vocabulary = Self {
            word_end: tokenizer.word_boundaries(),
            ..Self::default()
        };
        for word in words.iter().take(MAX_VOCABULARY_WORDS) {
            let word = word.as_ref().trim();
            if word.is_empty()
                || word.len() > MAX_PHRASE_BYTES
                || word.chars().any(char::is_control)
            {
                vocabulary.skipped += 1;
                continue;
            }
            let mut inserted = false;
            for variant in spellings(word) {
                if let Some(ids) = tokenizer.encode(&variant) {
                    if !ids.is_empty()
                        && ids.len() <= MAX_PHRASE_TOKENS
                        && tokenizer.starts_word(ids[0])
                    {
                        vocabulary.insert(&ids);
                        inserted = true;
                    }
                }
            }
            if inserted {
                vocabulary.words += 1;
            } else {
                vocabulary.skipped += 1;
            }
        }
        vocabulary.skipped += words.len().saturating_sub(MAX_VOCABULARY_WORDS);
        vocabulary
    }

    #[cfg(test)]
    pub(crate) fn from_token_paths(paths: &[&[u32]]) -> Self {
        let mut vocabulary = Self::default();
        for path in paths {
            vocabulary.insert(path);
            vocabulary.words += 1;
        }
        vocabulary
    }

    fn insert(&mut self, ids: &[u32]) {
        let mut node = ROOT as usize;
        for &id in ids {
            node = match self.nodes[node]
                .children
                .binary_search_by_key(&id, |&(t, _)| t)
            {
                Ok(at) => self.nodes[node].children[at].1 as usize,
                Err(at) => {
                    let next = self.nodes.len();
                    self.nodes.push(Node::default());
                    self.nodes[node].children.insert(at, (id, next as u32));
                    next
                }
            };
        }
        self.nodes[node].terminal = true;
    }

    /// Words that compiled into at least one token path.
    pub fn len(&self) -> usize {
        self.words
    }

    pub fn is_empty(&self) -> bool {
        self.words == 0
    }

    /// Words left out: empty, too long, unspellable, or past the limit.
    pub fn skipped(&self) -> usize {
        self.skipped
    }

    pub(crate) fn child(&self, node: u32, token: u32) -> Option<u32> {
        let children = &self.nodes[node as usize].children;
        children
            .binary_search_by_key(&token, |&(t, _)| t)
            .ok()
            .map(|at| children[at].1)
    }

    pub(crate) fn children(&self, node: u32) -> &[(u32, u32)] {
        &self.nodes[node as usize].children
    }

    pub(crate) fn terminal(&self, node: u32) -> bool {
        self.nodes[node as usize].terminal
    }

    /// Whether `token` can follow a finished word: it starts a new word or is
    /// punctuation. Without a tokenizer every token counts as a boundary.
    pub(crate) fn ends_word(&self, token: usize) -> bool {
        self.word_end.get(token).copied().unwrap_or(true)
    }
}

/// The spellings a dictated word may come out in: as written, lower case,
/// first letter capital, and every word capitalised.
fn spellings(word: &str) -> Vec<String> {
    fn capital(word: &str) -> String {
        let mut chars = word.chars();
        chars.next().map_or_else(String::new, |first| {
            first.to_uppercase().chain(chars).collect()
        })
    }
    let lower = word.to_lowercase();
    let mut out = vec![
        word.to_owned(),
        capital(&lower),
        lower
            .split(' ')
            .filter(|w| !w.is_empty())
            .map(capital)
            .collect::<Vec<_>>()
            .join(" "),
        lower,
    ];
    let mut seen = std::collections::HashSet::new();
    out.retain(|s| !s.is_empty() && seen.insert(s.clone()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spellings_cover_case_variants_without_duplicates() {
        assert_eq!(spellings("kubectl"), ["kubectl", "Kubectl"]);
        assert_eq!(spellings("Moinul"), ["Moinul", "moinul"]);
        assert_eq!(
            spellings("vkCmdWriteTimestamp"),
            [
                "vkCmdWriteTimestamp",
                "Vkcmdwritetimestamp",
                "vkcmdwritetimestamp"
            ]
        );
        assert_eq!(spellings("san josé"), ["san josé", "San josé", "San José"]);
    }

    #[test]
    fn trie_shares_prefixes_and_marks_phrase_ends() {
        let vocabulary = Vocabulary::from_token_paths(&[&[5, 7, 9], &[5, 7], &[6]]);
        let a = vocabulary.child(ROOT, 5).unwrap();
        let b = vocabulary.child(a, 7).unwrap();
        assert!(!vocabulary.terminal(a));
        assert!(vocabulary.terminal(b));
        assert!(vocabulary.terminal(vocabulary.child(b, 9).unwrap()));
        assert!(vocabulary.child(ROOT, 7).is_none());
        assert_eq!(
            vocabulary
                .children(ROOT)
                .iter()
                .map(|c| c.0)
                .collect::<Vec<_>>(),
            [5, 6]
        );
    }
}
