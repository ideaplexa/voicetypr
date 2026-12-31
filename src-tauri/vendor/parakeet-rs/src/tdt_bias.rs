//! ONNX adaptation of rust-speech-cpu's biased TDT walk. Speculative credit
//! expires with an incomplete spelling. A branch must beat the unmodified
//! greedy path over the same audio before replacing any emitted tokens.
use crate::error::{Error, Result};
use std::collections::HashMap;

#[derive(Default)]
struct Node {
    children: Vec<(usize, usize)>,
    terminal: bool,
}

pub(crate) struct Bias {
    nodes: Vec<Node>,
    boundaries: Vec<bool>,
    bonus: f64,
    floor: f32,
}

impl Bias {
    pub fn compile(pieces: &[String], words: &[String], bonus: f32, floor: f32) -> Option<Self> {
        if words.is_empty() || pieces.len() < 2 {
            return None;
        }
        // vocab.txt has no SentencePiece scores. Find a complete segmentation
        // with the fewest pieces, excluding special tokens and the final blank.
        let ids: HashMap<_, _> = pieces[..pieces.len() - 1]
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.is_empty() && !s.starts_with('<') && s.as_str() != "▁")
            .map(|(i, s)| (s.as_str(), i))
            .collect();
        let longest = ids.keys().map(|s| s.len()).max()?;
        let mut trie = Self {
            nodes: vec![Node::default()],
            boundaries: pieces
                .iter()
                .map(|s| {
                    !s.starts_with("<0x") && s.chars().next().is_none_or(|c| !c.is_alphanumeric())
                })
                .collect(),
            bonus: f64::from(bonus),
            floor,
        };
        for word in words.iter().take(500) {
            let word = word.trim();
            if word.is_empty() || word.len() > 200 || word.chars().any(char::is_control) {
                continue;
            }
            let lower = word.to_lowercase();
            let title = lower
                .split_whitespace()
                .map(capital)
                .collect::<Vec<_>>()
                .join(" ");
            let mut variants = [word.to_owned(), capital(&lower), title, lower];
            variants.sort_unstable();
            for (i, variant) in variants.iter().enumerate() {
                if i > 0 && variants[i - 1] == *variant {
                    continue;
                }
                let text: String = variant
                    .split_whitespace()
                    .flat_map(|w| std::iter::once('▁').chain(w.chars()))
                    .collect();
                let Some(path) = encode(&text, &ids, longest) else {
                    continue;
                };
                let mut node = 0;
                for token in path {
                    node = match trie.child(node, token) {
                        Some(next) => next,
                        None => {
                            let next = trie.nodes.len();
                            trie.nodes.push(Node::default());
                            trie.nodes[node].children.push((token, next));
                            next
                        }
                    };
                }
                trie.nodes[node].terminal = true;
            }
        }
        (trie.nodes.len() > 1).then_some(trie)
    }

    fn child(&self, node: usize, token: usize) -> Option<usize> {
        self.nodes[node]
            .children
            .iter()
            .find(|c| c.0 == token)
            .map(|c| c.1)
    }

    fn candidate(
        &self,
        node: usize,
        logits: &[f32],
        best: usize,
        start: bool,
    ) -> Option<(usize, usize)> {
        let root = if start && node != 0 {
            &self.nodes[0].children[..]
        } else {
            &[]
        };
        self.nodes[node]
            .children
            .iter()
            .chain(root)
            .copied()
            .filter(|&(t, _)| {
                (!start || t != best) && f64::from(logits[t]) + self.bonus > f64::from(logits[best])
            })
            .max_by(|a, b| logits[a.0].total_cmp(&logits[b.0]))
    }
}

fn capital(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .chain(chars)
        .collect()
}

fn encode(text: &str, ids: &HashMap<&str, usize>, longest: usize) -> Option<Vec<usize>> {
    let mut best = vec![(usize::MAX, 0, 0); text.len() + 1];
    best[0].0 = 0;
    for (end, _) in text
        .char_indices()
        .skip(1)
        .chain(std::iter::once((text.len(), ' ')))
    {
        let first = text.ceil_char_boundary(end.saturating_sub(longest));
        for (offset, _) in text[first..end].char_indices() {
            let start = first + offset;
            if best[start].0 >= 48 || best[start].0 + 1 >= best[end].0 {
                continue;
            }
            if let Some(&id) = ids.get(&text[start..end]) {
                best[end] = (best[start].0 + 1, start, id);
            }
        }
    }
    let mut end = text.len();
    if best[end].0 == usize::MAX {
        return None;
    }
    let mut path = Vec::with_capacity(best[end].0);
    while end != 0 {
        path.push(best[end].2);
        end = best[end].1;
    }
    path.reverse();
    Some(path)
}

#[derive(Clone)]
pub(crate) struct Path {
    pub frame: usize,
    pub last: i32,
    pub h: Vec<f32>,
    pub c: Vec<f32>,
    emitted: usize,
    node: usize,
    score: f64,
    pub result: (Vec<usize>, Vec<usize>, Vec<usize>),
}

impl Path {
    fn new(blank: usize) -> Self {
        Self {
            frame: 0,
            last: blank as i32,
            h: vec![0.; 1280],
            c: vec![0.; 1280],
            emitted: 0,
            node: 0,
            score: 0.,
            result: Default::default(),
        }
    }

    fn advance(&mut self, step: &Step<'_>, token: usize, bias: Option<&Bias>) -> Result<()> {
        let blank = token == step.tokens.len() - 1;
        if !blank {
            if self.h.len() != step.h.len() || self.c.len() != step.c.len() {
                return Err(Error::Model("Unexpected TDT state shape".into()));
            }
            self.h.copy_from_slice(step.h);
            self.c.copy_from_slice(step.c);
            self.result.0.push(token);
            self.result.1.push(self.frame);
            self.result.2.push(step.duration);
            self.last = token as i32;
            self.emitted += 1;
            if let Some(b) = bias {
                self.node = b
                    .child(self.node, token)
                    .or_else(|| b.child(0, token))
                    .unwrap_or(0);
            }
        }
        if step.duration > 0 || blank || self.emitted >= 10 {
            self.frame += step.duration.max(1);
            self.emitted = 0;
        }
        Ok(())
    }
}

struct Branch {
    path: Path,
    base: f64,
    since: usize,
    credit: f64,
    blanks: usize,
    complete: bool,
}

pub(crate) struct Step<'a> {
    tokens: &'a [f32],
    durations: &'a [f32],
    best: usize,
    duration: usize,
    h: &'a [f32],
    c: &'a [f32],
}

fn argmax(values: &[f32]) -> usize {
    values
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map_or(0, |p| p.0)
}

fn lse(values: &[f32], best: usize) -> f32 {
    let max = values[best];
    max + values
        .iter()
        .filter(|&&x| x > max - 16.)
        .map(|&x| f64::from((x - max).exp()))
        .sum::<f64>()
        .ln() as f32
}

impl<'a> Step<'a> {
    pub fn new(logits: &'a [f32], size: usize, h: &'a [f32], c: &'a [f32]) -> Result<Self> {
        if size == 0 || logits.len() <= size {
            return Err(Error::Model("Invalid TDT logits".into()));
        }
        let (tokens, durations) = logits.split_at(size);
        Ok(Self {
            tokens,
            durations,
            best: argmax(tokens),
            duration: argmax(durations),
            h,
            c,
        })
    }
    fn score(&self, token: usize, normalizer: f32) -> f64 {
        f64::from(self.tokens[token] - normalizer)
            + f64::from(self.durations[self.duration] - lse(self.durations, self.duration))
    }
}

pub(crate) struct Walk<'a> {
    plain: Path,
    bias: Option<&'a Bias>,
    branches: Vec<Branch>,
    history: Vec<(usize, f64)>,
}

impl<'a> Walk<'a> {
    pub fn new(blank: usize, bias: Option<&'a Bias>) -> Self {
        Self {
            plain: Path::new(blank),
            bias,
            branches: Vec::new(),
            history: Vec::new(),
        }
    }

    pub fn path(&self, index: Option<usize>) -> &Path {
        index.map_or(&self.plain, |i| &self.branches[i].path)
    }

    pub fn finish(self) -> Path {
        self.plain
    }

    pub fn next(&mut self, frames: usize) -> Option<Option<usize>> {
        loop {
            self.resolve(false);
            if let Some((i, _)) = self
                .branches
                .iter()
                .enumerate()
                .filter(|(_, b)| {
                    !b.complete && b.path.frame < self.plain.frame && b.path.frame < frames
                })
                .min_by_key(|(_, b)| b.path.frame)
            {
                return Some(Some(i));
            }
            if self.plain.frame < frames {
                return Some(None);
            }
            if self.branches.is_empty() {
                return None;
            }
            let bias = self.bias?;
            for b in &mut self.branches {
                b.complete |= bias.nodes[b.path.node].terminal;
            }
            self.branches.retain(|b| b.complete);
            self.resolve(true);
        }
    }

    pub fn push(&mut self, index: Option<usize>, s: Step<'_>) -> Result<()> {
        let Some(bias) = self.bias else {
            return self.plain.advance(&s, s.best, None);
        };
        if let Some(i) = index {
            let branch = &mut self.branches[i];
            let node = branch.path.node;
            let norm = lse(s.tokens, s.best);
            let candidate = bias
                .candidate(node, s.tokens, s.best, false)
                .filter(|&(t, _)| s.tokens[t] - norm >= bias.floor);
            let token = if let Some((token, _)) = candidate {
                branch.blanks = 0;
                branch.credit += bias.bonus;
                token
            } else if s.best == s.tokens.len() - 1 && branch.blanks < 6 {
                branch.blanks += 1;
                s.best
            } else {
                if bias.nodes[node].terminal && bias.boundaries[s.best] {
                    branch.complete = true;
                } else {
                    self.branches.swap_remove(i);
                }
                return Ok(());
            };
            branch.path.score += s.score(token, norm);
            return branch.path.advance(&s, token, self.bias);
        }

        if self.branches.is_empty() {
            self.history.clear();
        }
        let candidate = if self.branches.len() < 2 {
            bias.candidate(self.plain.node, s.tokens, s.best, true)
        } else {
            None
        };
        if candidate.is_some() || !self.branches.is_empty() {
            let norm = lse(s.tokens, s.best);
            if let Some((token, node)) =
                candidate.filter(|&(t, _)| s.tokens[t] - norm >= bias.floor)
            {
                let mut path = self.plain.clone();
                path.advance(&s, token, self.bias)?;
                path.node = node;
                path.score = s.score(token, norm);
                self.branches.push(Branch {
                    path,
                    base: self.plain.score,
                    since: self.history.len(),
                    credit: bias.bonus,
                    blanks: 0,
                    complete: false,
                });
            }
            if !self.branches.is_empty() {
                self.plain.score += s.score(s.best, norm);
            }
        }
        self.plain.advance(&s, s.best, self.bias)?;
        if !self.branches.is_empty() {
            self.history.push((self.plain.frame, self.plain.score));
        }
        Ok(())
    }

    fn resolve(&mut self, finished: bool) {
        let ready = |b: &Branch| b.complete && (finished || b.path.frame <= self.plain.frame);
        let mut winner = None;
        let mut margin = 0.;
        for (i, b) in self.branches.iter().enumerate().filter(|(_, b)| ready(b)) {
            let history = &self.history[b.since..];
            let at = history.partition_point(|(frame, _)| *frame < b.path.frame);
            let plain = history
                .get(at)
                .filter(|(frame, _)| *frame == b.path.frame)
                .or_else(|| at.checked_sub(1).map(|i| &history[i]))
                .map_or(b.base, |p| p.1);
            let diff = b.path.score + b.credit - (plain - b.base);
            if diff > margin {
                margin = diff;
                winner = Some(i);
            }
        }
        if let Some(index) = winner {
            let b = self.branches.swap_remove(index);
            self.plain = b.path;
            self.plain.score += b.base;
            self.branches.clear();
        } else {
            self.branches.retain(|b| !ready(b));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oxlint_cannot_bias_a_bare_space_or_end_at_a_byte_fallback() {
        let pieces = ["▁", "oxlint", "▁ox", "lint", "<0xC3>", "<blk>"].map(str::to_owned);
        let trie = Bias::compile(&pieces, &["oxlint".into()], 4., -4.).unwrap();
        assert_eq!(trie.nodes[0].children.len(), 1);
        assert!(trie.child(0, 0).is_none());
        assert!(trie.child(0, 2).is_some());
        assert!(!trie.boundaries[4]);
        let bare = ["▁", "oxlint", "<blk>"].map(str::to_owned);
        assert!(Bias::compile(&bare, &["oxlint".into()], 4., -4.).is_none());
    }

    fn decode(word: &str, first: f32, continuation: usize) -> Vec<usize> {
        let pieces = ["▁plain", "▁bias", "ed", "x", "<blk>"].map(str::to_owned);
        let bias = Bias::compile(&pieces, &[word.to_owned()], 2., -4.);
        let mut walk = Walk::new(4, bias.as_ref());
        let state = [0.; 1280];
        while let Some(index) = walk.next(2) {
            let path = walk.path(index);
            let mut logits = [-12.; 7];
            logits[6] = 0.; // duration 1
            if path.frame == 0 {
                logits[0] = 0.;
                logits[1] = first;
            } else if path.last == 1 {
                logits[continuation] = 0.;
            } else {
                logits[4] = 0.;
            }
            walk.push(index, Step::new(&logits, 5, &state, &state).unwrap())
                .unwrap();
        }
        walk.finish().result.0
    }

    #[test]
    fn only_a_plausible_complete_word_can_displace_the_plain_decode() {
        assert_eq!(decode("biased", -1., 2), [1, 2]);
        assert_eq!(decode("biased", -1., 3), [0]);
        assert_eq!(decode("biased", -6., 2), [0]);
        assert_eq!(decode("missing", -1., 2), [0]);
        assert_eq!(decode("", -1., 2), [0]);
    }

    #[test]
    fn matching_a_prefix_is_not_a_word_boundary() {
        assert_eq!(decode("bias", -1., 3), [0]);
        assert_eq!(decode("bias", -1., 4), [1]);
    }

    #[test]
    fn zero_duration_labels_cannot_loop_forever() {
        let mut walk = Walk::new(1, None);
        let state = [0.; 1280];
        while let Some(index) = walk.next(2) {
            walk.push(
                index,
                Step::new(&[1., 0., 1., 0.], 2, &state, &state).unwrap(),
            )
            .unwrap();
        }
        let (tokens, frames, durations) = walk.finish().result;
        assert_eq!(tokens.len(), 20);
        assert_eq!(&frames[10..], &[1; 10]);
        assert_eq!(durations, [0; 20]);
    }
}
