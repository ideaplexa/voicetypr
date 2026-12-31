//! Shallow-fusion context biasing for RNN-T / TDT beam search.
//!
//! Given raw context text (chat title, description/bio, video caption) or explicit phrases:
//! 1. Filters out common words the model already knows as a single SentencePiece BPE token (zero stopword lists,
//!    works across all 75 languages using the loaded model's own vocabulary).
//! 2. Ranks rare / OOV / proper-noun candidates by BPE fertility, piece rarity, source weight, and orthographic cues.
//! 3. Compiles the top phrases into a compact Aho-Corasick automaton over BPE token IDs with exact partial-match
//!    refund on failure fallback (Icefall / Sherpa-ONNX ContextGraph semantics).

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

/// Default per-BPE-token log-probability bonus for context biasing.
/// Partial matches are 100% refunded on failure fallback; 1.3 sits in the sweet spot for beam=4
/// (strong enough to rescue rare / cross-script words without crowding out true paths).
pub const DEFAULT_CONTEXT_SCORE: f32 = 1.3;

/// Maximum number of extracted phrases kept in a context graph.
const MAX_PHRASES: usize = 256;

#[derive(Clone, Debug)]
struct Node {
    edges: Vec<(u32, u16)>, // sorted by token id
    fail: u16,
    pending: f32, // uncommitted bonus along current partial prefix (0 at root and at complete-match nodes)
    output: f32,  // bonus committed when entering this node (non-zero at complete-match nodes)
}

/// Compact Aho-Corasick context graph over BPE token IDs for one language.
#[derive(Clone, Debug)]
pub struct ContextGraph {
    nodes: Vec<Node>,
    /// Fast O(1) root transition table indexed by token id (`0` = no root edge).
    root: Vec<u16>,
}

impl ContextGraph {
    /// Build a context graph from raw prioritized text sources `(text, weight)` using `pieces` and `allowed_ids`.
    /// Returns `None` if no biasable phrases are extracted.
    pub fn from_sources(pieces: &[String], allowed_ids: &[u32], sources: &[(&str, f32)], score: f32) -> Option<Self> {
        let phrases = extract_phrases(pieces, allowed_ids, sources, MAX_PHRASES);
        if phrases.is_empty() {
            return None;
        }
        let refs: Vec<&str> = phrases.iter().map(|s| s.as_str()).collect();
        Self::from_phrases(pieces, allowed_ids, &refs, score)
    }

    /// Build a context graph from explicit phrases using `pieces` and `allowed_ids`.
    /// Returns `None` if none of the phrases encode into `1..=16` valid tokens.
    pub fn from_phrases(pieces: &[String], allowed_ids: &[u32], phrases: &[&str], score: f32) -> Option<Self> {
        let score = if score > 0.0 && score.is_finite() { score } else { DEFAULT_CONTEXT_SCORE };
        let bpe = BpeEncoder::new(pieces, allowed_ids);
        let mut seqs: Vec<Vec<u32>> = Vec::new();
        let mut accepted_keys: Vec<String> = Vec::new();
        for &raw in phrases {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let canonical = to_lower(&trimmed.replace('_', " "))
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if canonical.is_empty() {
                continue;
            }
            let already_counted = accepted_keys.contains(&canonical);
            if !already_counted && accepted_keys.len() >= MAX_PHRASES {
                continue;
            }
            let all_ascii_upper = trimmed.chars().any(|c| c.is_ascii_alphabetic())
                && trimmed.chars().filter(|c| c.is_alphabetic()).all(|c| c.is_ascii_uppercase());
            // Add casing + `_` -> space variants, while applying short-stopword and all-caps acronym
            // false-positive guards independently of BPE token count (`ids.len()`).
            let mut bases: Vec<String> = Vec::with_capacity(2);
            bases.push(String::from(trimmed));
            if trimmed.contains('_') {
                let spaced: String = trimmed.replace('_', " ").split_whitespace().collect::<Vec<_>>().join(" ");
                if !spaced.is_empty() && spaced != trimmed {
                    bases.push(spaced);
                }
            }
            let mut variants: Vec<String> = Vec::with_capacity(6);
            let mut push_var = |s: String| {
                if !variants.contains(&s) {
                    variants.push(s);
                }
            };
            for base in &bases {
                push_var(base.clone());
                // Do not expand all-ASCII-uppercase acronyms (`PR`, `CAN`, `IT`, `US`) into lowercase/title-case
                // common words — regardless of how many BPE pieces the lowercase form splits into!
                if !all_ascii_upper {
                    let lower = to_lower(base);
                    push_var(lower.clone());
                    push_var(title_case(&lower));
                }
            }
            let mut added_any = false;
            for v in variants {
                let alnum_chars = v.chars().filter(|c| c.is_alphanumeric()).count();
                let min_chars = if all_ascii_upper {
                    2
                } else if v.is_ascii() {
                    3
                } else {
                    2
                };
                if alnum_chars < min_chars {
                    continue;
                }
                let Some(ids) = bpe.encode_phrase(&v) else {
                    continue;
                };
                if ids.is_empty() || ids.len() > 16 {
                    continue;
                }
                added_any = true;
                if !seqs.contains(&ids) {
                    seqs.push(ids);
                }
            }
            if added_any && !already_counted {
                accepted_keys.push(canonical);
            }
        }
        if seqs.is_empty() {
            return None;
        }
        Some(Self::from_token_seqs(&seqs, pieces.len(), score))
    }

    /// Build the Aho-Corasick automaton directly from token ID sequences (also used by unit tests).
    pub(crate) fn from_token_seqs(seqs: &[Vec<u32>], vocab_size: usize, score: f32) -> Self {
        let mut nodes = vec![Node { edges: Vec::new(), fail: 0, pending: 0.0, output: 0.0 }];
        let mut is_end = vec![false];

        // 1. Insert all sequences into trie.
        for seq in seqs {
            if seq.is_empty() {
                continue;
            }
            let mut cur = 0usize;
            for &tok in seq {
                if let Some(&(_, next)) = nodes[cur].edges.iter().find(|&&(t, _)| t == tok) {
                    cur = next as usize;
                } else {
                    if nodes.len() >= u16::MAX as usize {
                        break;
                    }
                    let next = nodes.len() as u16;
                    nodes[cur].edges.push((tok, next));
                    nodes.push(Node { edges: Vec::new(), fail: 0, pending: 0.0, output: 0.0 });
                    is_end.push(false);
                    cur = next as usize;
                }
            }
            is_end[cur] = true;
        }

        for n in &mut nodes {
            n.edges.sort_unstable_by_key(|&(t, _)| t);
        }

        // 2. BFS: compute pending/output scores and Aho-Corasick failure links.
        let mut q = VecDeque::new();
        let root_edges = nodes[0].edges.clone();
        for &(_, child) in &root_edges {
            let c = child as usize;
            nodes[c].fail = 0;
            if is_end[c] {
                nodes[c].output = score;
                nodes[c].pending = 0.0;
            } else {
                nodes[c].pending = score;
            }
            q.push_back(c);
        }

        while let Some(u) = q.pop_front() {
            let u_pending = nodes[u].pending;
            let u_edges = nodes[u].edges.clone();
            for &(tok, child) in &u_edges {
                let c = child as usize;
                if is_end[c] {
                    nodes[c].output = u_pending + score;
                    nodes[c].pending = 0.0;
                } else {
                    nodes[c].pending = u_pending + score;
                }
                let mut f = nodes[u].fail as usize;
                while f != 0 && find_edge(&nodes[f].edges, tok).is_none() {
                    f = nodes[f].fail as usize;
                }
                let fail_target = find_edge(&nodes[f].edges, tok).unwrap_or(0);
                nodes[c].fail = fail_target;
                q.push_back(c);
            }
        }

        // 3. Build O(1) root transition lookup table.
        let mut root = vec![0u16; vocab_size.max(1)];
        for &(tok, child) in &nodes[0].edges {
            if (tok as usize) < root.len() {
                root[tok as usize] = child;
            }
        }

        ContextGraph { nodes, root }
    }

    /// Advance from `state` on emitted non-blank `token_id`, returning `(next_state, logp_delta)`.
    #[inline]
    pub fn step(&self, state: u16, token_id: u32) -> (u16, f32) {
        if state == 0 {
            let next = self.root.get(token_id as usize).copied().unwrap_or(0);
            if next == 0 {
                return (0, 0.0);
            }
            return match self.nodes.get(next as usize) {
                Some(n) => (next, n.pending + n.output),
                None => (0, 0.0),
            };
        }
        let Some(prev) = self.nodes.get(state as usize) else {
            return (0, 0.0);
        };
        let prev_pending = prev.pending;
        let mut cur = state as usize;
        let next = loop {
            let Some(cn) = self.nodes.get(cur) else {
                break 0;
            };
            if let Some(n) = find_edge(&cn.edges, token_id) {
                break n;
            }
            if cur == 0 {
                break 0;
            }
            cur = cn.fail as usize;
            if cur == 0 {
                break self.root.get(token_id as usize).copied().unwrap_or(0);
            }
        };
        match self.nodes.get(next as usize) {
            Some(n) => (next, n.pending + n.output - prev_pending),
            None => (0, -prev_pending),
        }
    }

    /// Score delta only (used in inner beam loop before creating a surviving hypothesis).
    #[inline]
    pub fn delta(&self, state: u16, token_id: u32) -> f32 {
        self.step(state, token_id).1
    }

    /// Score adjustment at end of utterance: refunds any uncommitted partial prefix bonus.
    #[inline]
    pub fn finalize(&self, state: u16) -> f32 {
        -self.nodes.get(state as usize).map_or(0.0, |n| n.pending)
    }
}

#[inline]
fn find_edge(edges: &[(u32, u16)], tok: u32) -> Option<u16> {
    if edges.len() <= 8 {
        edges.iter().find(|&&(t, _)| t == tok).map(|&(_, n)| n)
    } else {
        edges.binary_search_by_key(&tok, |&(t, _)| t).ok().map(|i| edges[i].1)
    }
}

/// Optimal SentencePiece BPE encoder (minimum pieces, tie-broken by lowest piece-ID sum = highest
/// training frequency) restricted to one language's allowed token IDs.
struct BpeEncoder<'a> {
    pieces: &'a [String],
    allowed: Vec<u32>,
    vocab_size: usize,
}

impl<'a> BpeEncoder<'a> {
    fn new(pieces: &'a [String], allowed_ids: &[u32]) -> Self {
        let mut allowed: Vec<u32> = allowed_ids
            .iter()
            .copied()
            .filter(|&id| {
                id != 0
                    && id != crate::text::EOU_TOKEN
                    && pieces.get(id as usize).is_some_and(|p| !p.is_empty() && !p.starts_with('<'))
            })
            .collect();
        allowed.sort_unstable();
        allowed.dedup();
        BpeEncoder { pieces, allowed, vocab_size: pieces.len().max(1) }
    }

    /// Encode a single word (prepends SentencePiece `▁`) using DP to find the minimum-piece,
    /// highest-frequency segmentation. Returns `None` if any byte cannot be covered.
    fn encode_word(&self, word: &str) -> Option<Vec<u32>> {
        if word.is_empty() {
            return None;
        }
        let mut s = String::with_capacity(word.len() + 3);
        s.push('▁');
        s.push_str(word);
        let n = s.len();
        // dp[i] = (piece_count, piece_id_sum, prev_byte_pos, piece_id)
        let mut dp: Vec<(usize, u64, usize, u32)> = vec![(usize::MAX, u64::MAX, 0, 0); n + 1];
        dp[0] = (0, 0, 0, 0);
        for pos in 0..n {
            let (cnt, sum, _, _) = dp[pos];
            if cnt == usize::MAX {
                continue;
            }
            let Some(rem) = s.get(pos..) else {
                continue;
            };
            for &id in &self.allowed {
                let Some(p) = self.pieces.get(id as usize) else {
                    continue;
                };
                let plen = p.len();
                if plen == 0 || plen > rem.len() || !rem.starts_with(p.as_str()) {
                    continue;
                }
                let next = pos + plen;
                let ncnt = cnt + 1;
                let nsum = sum.saturating_add(id as u64);
                let cur = dp[next];
                if ncnt < cur.0 || (ncnt == cur.0 && nsum < cur.1) {
                    dp[next] = (ncnt, nsum, pos, id);
                }
            }
        }
        if dp[n].0 == usize::MAX {
            return None;
        }
        let mut out = Vec::with_capacity(dp[n].0);
        let mut cur = n;
        while cur > 0 {
            let (_, _, prev, id) = dp[cur];
            out.push(id);
            if prev >= cur {
                return None;
            }
            cur = prev;
        }
        out.reverse();
        Some(out)
    }

    /// Encode a single word or multi-word phrase (space-separated).
    fn encode_phrase(&self, phrase: &str) -> Option<Vec<u32>> {
        let mut out = Vec::new();
        for w in phrase.split_whitespace() {
            let ids = self.encode_word(w)?;
            out.extend_from_slice(&ids);
        }
        if out.is_empty() { None } else { Some(out) }
    }
}

/// Extract the top rare / OOV words and title bigrams from prioritized raw text sources using the model's BPE vocab.
///
/// Drops common words that encode to a single BPE token (meaning the model already knows them well),
/// URLs, emails, pure numbers, short (<3 char) tokens, and unpronounceable strings.
pub fn extract_phrases(pieces: &[String], allowed_ids: &[u32], sources: &[(&str, f32)], max_phrases: usize) -> Vec<String> {
    if max_phrases == 0 || sources.is_empty() || pieces.is_empty() {
        return Vec::new();
    }
    let bpe = BpeEncoder::new(pieces, allowed_ids);
    let mut best: Vec<(String, String, f32)> = Vec::new(); // (lower_key, display_form, score)

    let mut add_cand = |key: String, display: String, score: f32| {
        if let Some(entry) = best.iter_mut().find(|e| e.0 == key) {
            if score > entry.2 {
                entry.1 = display;
                entry.2 = score;
            }
        } else {
            best.push((key, display, score));
        }
    };

    for &(text, src_weight) in sources {
        if text.is_empty() || src_weight <= 0.0 {
            continue;
        }
        let is_title = src_weight >= 1.8;
        let mut prev_sent_end = true;
        let mut prev_title_word: Option<(String, usize)> = None;

        for raw in text.split_whitespace() {
            let ends_sent = raw.ends_with(['.', '!', '?', '…', '\n']);
            let cleaned = clean_token(raw);
            let char_len = cleaned.chars().count();
            if !(3..=32).contains(&char_len) || !is_pronounceable(cleaned) {
                prev_sent_end = ends_sent;
                prev_title_word = None;
                continue;
            }

            let lower = to_lower(cleaned);
            let Some(lower_ids) = bpe.encode_word(&lower) else {
                prev_sent_end = ends_sent;
                prev_title_word = None;
                continue;
            };

            let (is_mid_cap, is_camel, is_acronym) = ortho_flags(cleaned, !prev_sent_end);
            let n_pieces = lower_ids.len();

            // Core BPE-fertility filter:
            // Single-token words are common words the model already knows -> reject them
            // (except CamelCase / acronym brand names explicitly in the chat title).
            let keep = if n_pieces <= 1 {
                is_title && (is_camel || is_acronym) && char_len >= 3
            } else {
                n_pieces <= 8
            };

            if keep {
                let avg_rank = lower_ids.iter().map(|&id| id as f32).sum::<f32>()
                    / (n_pieces as f32 * bpe.vocab_size as f32);
                let ortho = (if is_camel { 1.5 } else { 0.0 })
                    + (if is_mid_cap { 1.0 } else { 0.0 })
                    + (if is_acronym { 1.2 } else { 0.0 });
                let score = src_weight * (n_pieces as f32 + avg_rank + ortho);
                add_cand(lower.clone(), String::from(cleaned), score);
            }

            // For chat/contact titles (e.g. "Pavel Durov"), also consider adjacent 2-word names
            // when at least one word is rare or capitalized.
            if is_title && n_pieces <= 6 {
                if let Some((ref prev_w, prev_n)) = prev_title_word
                    && prev_n + n_pieces >= 3 && prev_n + n_pieces <= 9 {
                    let mut bigram = String::with_capacity(prev_w.len() + 1 + cleaned.len());
                    bigram.push_str(prev_w);
                    bigram.push(' ');
                    bigram.push_str(cleaned);
                    let bigram_key = to_lower(&bigram);
                    let score = src_weight * ((prev_n + n_pieces) as f32 + 1.5);
                    add_cand(bigram_key, bigram, score);
                }
                prev_title_word = Some((String::from(cleaned), n_pieces));
            } else {
                prev_title_word = None;
            }

            prev_sent_end = ends_sent;
        }
    }

    best.sort_by(|a, b| b.2.total_cmp(&a.2));
    best.truncate(max_phrases);
    best.into_iter().map(|(_, display, _)| display).collect()
}

fn clean_token(raw: &str) -> &str {
    let s = raw.trim_start_matches(['@', '#', '(', '[', '{', '"', '\'', '«', '“', '—', '–', '-']);
    s.trim_end_matches(|c: char| !c.is_alphanumeric())
}

fn is_pronounceable(s: &str) -> bool {
    let mut letters = 0usize;
    let mut digits = 0usize;
    for c in s.chars() {
        if c == '_' || c == '/' || c == '=' || c == '\\' {
            return false;
        }
        if c.is_alphabetic() {
            letters += 1;
        } else if c.is_numeric() {
            digits += 1;
        } else if !matches!(c, '-' | '\'' | '’') {
            return false;
        }
    }
    letters >= 2 && digits <= 2
}

fn ortho_flags(s: &str, mid_sentence: bool) -> (bool, bool, bool) {
    let mut chars = s.chars();
    let first = chars.next().unwrap_or('a');
    let first_upper = first.is_uppercase();
    let mut has_lower = first.is_lowercase();
    let mut has_internal_upper = false;
    let mut all_upper = first_upper;
    let mut letter_count = if first.is_alphabetic() { 1 } else { 0 };
    for c in chars {
        if c.is_alphabetic() {
            letter_count += 1;
            if c.is_uppercase() {
                if has_lower {
                    has_internal_upper = true;
                }
            } else {
                all_upper = false;
                if c.is_lowercase() {
                    has_lower = true;
                }
            }
        }
    }
    let is_acronym = all_upper && (3..=6).contains(&letter_count);
    let is_camel = has_internal_upper || (first_upper && has_lower && s.chars().skip(1).any(|c| c.is_uppercase()));
    let is_mid_cap = mid_sentence && first_upper && has_lower;
    (is_mid_cap, is_camel, is_acronym)
}

fn to_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        for lc in c.to_lowercase() {
            out.push(lc);
        }
    }
    out
}

fn title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut cap_next = true;
    for c in s.chars() {
        if c.is_whitespace() {
            out.push(c);
            cap_next = true;
        } else if cap_next {
            for uc in c.to_uppercase() {
                out.push(uc);
            }
            cap_next = false;
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aho_corasick_complete_and_partial_refund() {
        // Phrase [10, 20, 30] with score 1.5
        let cg = ContextGraph::from_token_seqs(&[vec![10, 20, 30]], 64, 1.5);

        // Complete match: 10 -> 20 -> 30 -> 99
        let (s1, d1) = cg.step(0, 10);
        let (s2, d2) = cg.step(s1, 20);
        let (s3, d3) = cg.step(s2, 30);
        let (s4, d4) = cg.step(s3, 99);
        let total_complete = d1 + d2 + d3 + d4 + cg.finalize(s4);
        assert!((total_complete - 4.5).abs() < 1e-5, "expected +4.5, got {total_complete}");

        // Abandoned partial match: 10 -> 20 -> 99 (must refund to exact 0.0!)
        let (p1, pd1) = cg.step(0, 10);
        let (p2, pd2) = cg.step(p1, 20);
        let (p3, pd3) = cg.step(p2, 99);
        let total_abandoned = pd1 + pd2 + pd3 + cg.finalize(p3);
        assert!(total_abandoned.abs() < 1e-5, "expected 0.0 refund, got {total_abandoned}");

        // Partial match cut off at EOF: 10 -> 20 -> finalize (must refund to exact 0.0!)
        let total_eof_partial = pd1 + pd2 + cg.finalize(p2);
        assert!(total_eof_partial.abs() < 1e-5, "expected 0.0 at EOF, got {total_eof_partial}");
    }

    #[test]
    fn bpe_filter_drops_common_single_piece_words() {
        let pieces: Vec<String> = vec![
            "<blk>", "▁the", "▁channel", "▁official", "▁hello", "▁video",
            "▁t", "iny", "as", "r", "▁z", "ap", "<eou>", "form", "er",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let allowed: Vec<u32> = (1..pieces.len() as u32).collect();

        let extracted = extract_phrases(
            &pieces,
            &allowed,
            &[
                ("TinyASR", 2.0),
                ("hello the official channel video about Zapformer https://t.me/test добрый", 1.0),
            ],
            10,
        );
        assert!(extracted.iter().any(|w| w.eq_ignore_ascii_case("TinyASR")), "got {extracted:?}");
        assert!(extracted.iter().any(|w| w.eq_ignore_ascii_case("Zapformer")), "got {extracted:?}");
        assert!(!extracted.iter().any(|w| w.eq_ignore_ascii_case("channel")), "should drop common word: {extracted:?}");
        assert!(!extracted.iter().any(|w| w.eq_ignore_ascii_case("official")), "should drop common word: {extracted:?}");
        assert!(!extracted.iter().any(|w| w.eq_ignore_ascii_case("video")), "should drop common word: {extracted:?}");
    }

    #[test]
    fn context_never_panics_on_arbitrary_utf8_and_edge_cases() {
        let pieces: Vec<String> = vec!["<blk>", "▁a", "b", "▁д", "о", "б", "р", "ы", "й"]
            .into_iter()
            .map(String::from)
            .collect();
        let allowed: Vec<u32> = (1..pieces.len() as u32).collect();
        let nasty = [
            "",
            " ",
            "@",
            "@@@",
            "д",
            "д@а",
            "добрый день 🎉🚀🔥",
            "مرحبا بالعالم 中文 日本語 한국어 ខ្មែរ",
            "e\u{0301}xample\u{200d}test",
            "https://t.me/канал/123 user@домен.рф",
            "a_b_c 1234567890 ---...!!!",
        ];
        for s in nasty {
            let _ = ContextGraph::from_sources(&pieces, &allowed, &[(s, 2.0), (s, 1.0)], f32::NAN);
            let _ = ContextGraph::from_sources(&pieces, &allowed, &[(s, -1.0)], f32::INFINITY);
            let _ = ContextGraph::from_phrases(&pieces, &allowed, &[s], 0.0);
        }
        if let Some(cg) = ContextGraph::from_phrases(&pieces, &allowed, &["добрый"], 1.5) {
            // Out-of-bounds state and token IDs must never panic.
            let _ = cg.step(u16::MAX, u32::MAX);
            let _ = cg.delta(u16::MAX, u32::MAX);
            let _ = cg.finalize(u16::MAX);
        }
    }

    #[test]
    fn dp_bpe_finds_minimum_piece_segmentation() {
        // Greedy longest-match on "Aviasales" would pick "▁Avia" + "s" + "a" + "l" + "e" + "s" (6 pieces),
        // or "▁Avias" + "a" + "l" + "e" + "s" (5 pieces), whereas DP finds "▁Avia" + "sales" (2 pieces)!
        let pieces: Vec<String> = vec![
            "<blk>", "▁Avias", "▁Avia", "sales", "a", "l", "e", "s",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let allowed: Vec<u32> = (1..pieces.len() as u32).collect();
        let bpe = BpeEncoder::new(&pieces, &allowed);
        assert_eq!(bpe.encode_word("Aviasales"), Some(vec![2, 3]));
    }

    #[test]
    fn supports_256_distinct_phrases_with_dedup_before_budget() {
        let mut pieces: Vec<String> = vec!["<blk>".into(), "▁Term".into(), "▁Voicetypr".into(), "x".into()];
        for i in 0..260 {
            pieces.push(alloc::format!("p{i}"));
        }
        let allowed: Vec<u32> = (1..pieces.len() as u32).collect();
        let mut phrases: Vec<String> = Vec::new();
        // Leading duplicate casing entries must only count once against the 256-phrase budget!
        for _ in 0..40 {
            phrases.push("Termp0".into());
            phrases.push("termp0".into());
        }
        for i in 0..255 {
            phrases.push(alloc::format!("Termp{i}"));
        }
        phrases.push("Voicetyprx".into()); // 256th distinct phrase -> ["▁Voicetypr", "x"] = [2, 3]
        let refs: Vec<&str> = phrases.iter().map(String::as_str).collect();
        let cg = ContextGraph::from_phrases(&pieces, &allowed, &refs, 1.8).expect("graph built");
        let (s1, d1) = cg.step(0, 2);
        let (s2, d2) = cg.step(s1, 3);
        assert!(
            (d1 + d2 + cg.finalize(s2) - 3.6).abs() < 1e-5,
            "256th distinct phrase must not be truncated by duplicates: got {}",
            d1 + d2 + cg.finalize(s2)
        );
    }

    #[test]
    fn handles_underscores_and_1token_terms_without_single_or_multitoken_stopword_false_positives() {
        // Notice `_` is absent from `pieces` (matching `en-ru-uk` and `gu-bn-pa-si-or-as`),
        // and `can` / `in` also have multi-token subword decompositions (`▁c` + `an`, `▁i` + `n`)!
        let pieces: Vec<String> = vec![
            "<blk>",      // 0
            "▁rust",      // 1
            "▁Rust",      // 2
            "▁analyzer",  // 3
            "▁Analyzer",  // 4
            "▁status",    // 5
            "▁i",         // 6
            "n",          // 7
            "▁pr",        // 8
            "▁P",         // 9
            "R",          // 10
            "▁C",         // 11
            "<eou>",      // 12 (EOU_TOKEN)
            "AN",         // 13
            "▁c",         // 14
            "an",         // 15
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let allowed: Vec<u32> = (1..pieces.len() as u32).collect();

        let cg = ContextGraph::from_phrases(
            &pieces,
            &allowed,
            &["rust_analyzer", "status", "in", "A", "PR", "CAN"],
            1.8,
        )
        .expect("graph built");

        // 1) `rust_analyzer` normalizes `_` -> space and matches both `rust analyzer` [1, 3] and `Rust Analyzer` [2, 4].
        let (s1, d1) = cg.step(0, 1);
        let (s2, d2) = cg.step(s1, 3);
        assert!((d1 + d2 + cg.finalize(s2) - 3.6).abs() < 1e-5);
        let (t1, td1) = cg.step(0, 2);
        let (t2, td2) = cg.step(t1, 4);
        assert!((td1 + td2 + cg.finalize(t2) - 3.6).abs() < 1e-5);

        // 2) >= 3-char 1-token phrase `status` [5] is accepted cleanly (+1.8).
        let (st, ds) = cg.step(0, 5);
        assert!((ds + cg.finalize(st) - 1.8).abs() < 1e-5);

        // 3) 2-char multi-token stopword `in` -> [`▁i`, `n`] ([6, 7]) and lowercased `pr` [8] from `PR` are rejected,
        //    while exact 2-token `PR` [9, 10] IS accepted (+3.6).
        let (i1, id1) = cg.step(0, 6);
        let (i2, id2) = cg.step(i1, 7);
        assert_eq!(id1 + id2 + cg.finalize(i2), 0.0);
        assert_eq!(cg.step(0, 8).1, 0.0);
        let (p1, pd1) = cg.step(0, 9);
        let (p2, pd2) = cg.step(p1, 10);
        assert!((pd1 + pd2 + cg.finalize(p2) - 3.6).abs() < 1e-5);

        // 4) All-caps acronym `CAN` [11, 13] is accepted (+3.6), while its multi-token lowercase form `can` -> [`▁c`, `an`] ([14, 15]) is NOT biased!
        let (lc1, lcd1) = cg.step(0, 14);
        let (lc2, lcd2) = cg.step(lc1, 15);
        assert_eq!(lcd1 + lcd2 + cg.finalize(lc2), 0.0);
        let (c1, cd1) = cg.step(0, 11);
        let (c2, cd2) = cg.step(c1, 13);
        assert!((cd1 + cd2 + cg.finalize(c2) - 3.6).abs() < 1e-5);
    }
}
