//! Shallow-fusion vocabulary biasing on top of the greedy TDT walk.
//!
//! The plain greedy path always runs exactly as [\`Model::decode\`] does. When a
//! vocabulary token is acoustically plausible and its credit would change the
//! greedy choice, a branch follows that spelling beside the plain path. A branch
//! that leaves the vocabulary before a word ends is dropped with all of its
//! credit. A completed branch replaces the plain path only if its acoustic score
//! plus credit beats the plain path's acoustic score over no more audio than
//! the branch covered, so the comparison never favours the branch.

use super::{
    winning_margin, DecodeResult, DecoderScratch, Encoded, Error, GreedyWalk, JointScratch, Model,
    PredictionScratch, PredictorState, StepMargin, BLANK, HIDDEN, WIDTH,
};
use crate::bias::{BiasOptions, BiasStats, Vocabulary, ROOT};

const MAX_BRANCH_BLANKS: u32 = 6;

#[derive(Clone)]
struct Path {
    walk: GreedyWalk,
    state: PredictorState,
    prediction: Vec<f32>,
    result: DecodeResult,
    score: f64,
    node: Option<u32>,
}

struct Branch {
    path: Path,
    node: u32,
    credit: f64,
    plain_base: f64,
    since: usize,
    blanks: u32,
    complete: bool,
}

struct Scores {
    token_lse: f32,
    duration_lse: f32,
}

/// Log-sum-exp that skips terms more than `SKIP` below the maximum: each
/// skipped term is under e^-SKIP of the total, so with 8,193 logits the result
/// is within 1e-3 nats of the exact value at a fraction of the exponentials.
fn log_sum_exp(values: &[f32]) -> f32 {
    const SKIP: f32 = 16.0;
    let max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum: f64 = values
        .iter()
        .filter(|&&v| v > max - SKIP)
        .map(|&v| f64::from(crate::math::expf(v - max)))
        .sum();
    max + sum.ln() as f32
}

impl Scores {
    fn of(logits: &[f32]) -> Self {
        Self {
            token_lse: log_sum_exp(&logits[..=BLANK]),
            duration_lse: log_sum_exp(&logits[BLANK + 1..]),
        }
    }
    fn step(&self, logits: &[f32], token: usize, duration: usize) -> f64 {
        f64::from(logits[token] - self.token_lse)
            + f64::from(logits[BLANK + 1 + duration] - self.duration_lse)
    }
}

impl Model {
    fn joint_at<'a>(
        &self,
        encoder: &[f32],
        path: &Path,
        scratch: &'a mut JointScratch,
    ) -> Result<&'a [f32], Error> {
        let frame = path.walk.frame;
        self.joint_projected_into(
            &encoder[frame * HIDDEN..(frame + 1) * HIDDEN],
            &path.prediction,
            scratch,
        )?;
        Ok(&scratch.logits)
    }

    fn emit(
        &self,
        path: &mut Path,
        token: usize,
        scratch: &mut PredictionScratch,
    ) -> Result<(), Error> {
        path.result.tokens.push(token as u32);
        self.predict_step_into(token, &mut path.state, &mut path.prediction, scratch)
    }

    pub fn decode_biased(
        &self,
        encoded: &Encoded,
        vocabulary: &Vocabulary,
        options: BiasOptions,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<(DecodeResult, BiasStats), Error> {
        if encoded.valid_frames > encoded.frames
            || encoded.data.len() != encoded.frames.checked_mul(WIDTH).ok_or(Error::Shape)?
        {
            return Err(Error::Shape);
        }
        if cancelled() {
            return Err(Error::Cancelled);
        }
        let bonus = f64::from(options.token_bonus);
        let floor = options.acoustic_floor;
        let encoder = self.linear("joint.enc", &encoded.data, encoded.frames, true)?;
        let mut scratch = DecoderScratch::new();
        let mut state = PredictorState::default();
        let mut prediction = vec![0.0; HIDDEN];
        self.predict_step_into(BLANK, &mut state, &mut prediction, &mut scratch.prediction)?;
        let mut plain = Path {
            walk: GreedyWalk::default(),
            state,
            prediction,
            result: DecodeResult::default(),
            score: 0.0,
            node: None,
        };
        let mut branches: Vec<Branch> = Vec::new();
        let mut history: Vec<(usize, f64)> = Vec::new();
        let mut stats = BiasStats::default();
        loop {
            if cancelled() {
                return Err(Error::Cancelled);
            }
            let next_branch = branches
                .iter()
                .enumerate()
                .filter(|(_, b)| !b.complete)
                .min_by_key(|(_, b)| b.path.walk.frame)
                .map(|(i, b)| (i, b.path.walk.frame));
            if let Some((index, _)) = next_branch.filter(|&(_, f)| f < plain.walk.frame) {
                stats.branch_steps += 1;
                if !self.step_branch(
                    &encoder,
                    encoded.valid_frames,
                    &mut branches[index],
                    vocabulary,
                    bonus,
                    floor,
                    &mut scratch,
                )? {
                    branches.swap_remove(index);
                }
                resolve(&mut plain, &mut branches, &history, &mut stats, false);
                continue;
            }
            if plain.walk.frame >= encoded.valid_frames {
                if branches.is_empty() {
                    break;
                }
                for branch in &mut branches {
                    branch.complete = branch.complete || vocabulary.terminal(branch.node);
                }
                branches.retain(|b| b.complete);
                resolve(&mut plain, &mut branches, &history, &mut stats, true);
                continue;
            }
            let logits = self.joint_at(&encoder, &plain, &mut scratch.joint)?;
            let before = plain.walk.clone();
            let step = plain.walk.step(&logits[..=BLANK], &logits[BLANK + 1..])?;
            let mut scores = None;
            if branches.is_empty() {
                history.clear();
            }
            if !vocabulary.is_empty() && branches.len() < usize::from(options.max_branches) {
                if let Some(branch) = self.start_branch(
                    &plain,
                    before,
                    logits,
                    &step,
                    &mut scores,
                    vocabulary,
                    bonus,
                    floor,
                    &mut scratch.prediction,
                )? {
                    stats.branches_started += 1;
                    branches.push(Branch {
                        since: history.len(),
                        ..branch
                    });
                }
            }
            if !branches.is_empty() {
                let scores = scores.get_or_insert_with(|| Scores::of(logits));
                plain.score += scores.step(logits, step.token, step.duration);
                history.push((plain.walk.frame, plain.score));
            }
            let token = step.token;
            plain.result.steps.push(step);
            if token != BLANK {
                self.emit(&mut plain, token, &mut scratch.prediction)?;
                plain.node = plain
                    .node
                    .and_then(|n| vocabulary.child(n, token as u32))
                    .or_else(|| vocabulary.child(ROOT, token as u32));
            }
            resolve(&mut plain, &mut branches, &history, &mut stats, false);
        }
        Ok((plain.result, stats))
    }

    #[allow(clippy::too_many_arguments)]
    fn start_branch(
        &self,
        plain: &Path,
        before: GreedyWalk,
        logits: &[f32],
        step: &StepMargin,
        scores: &mut Option<Scores>,
        vocabulary: &Vocabulary,
        bonus: f64,
        floor: f32,
        prediction_scratch: &mut PredictionScratch,
    ) -> Result<Option<Branch>, Error> {
        let chosen = logits[step.token];
        let mut best: Option<(u32, u32)> = None;
        let mut consider = |children: &[(u32, u32)]| {
            for &(token, node) in children {
                let value = logits[token as usize];
                if token as usize != step.token
                    && f64::from(value) + bonus > f64::from(chosen)
                    && best.is_none_or(|(t, _)| value > logits[t as usize])
                {
                    best = Some((token, node));
                }
            }
        };
        if let Some(node) = plain.node {
            consider(vocabulary.children(node));
        }
        consider(vocabulary.children(ROOT));
        let Some((token, node)) = best else {
            return Ok(None);
        };
        let scores = scores.get_or_insert_with(|| Scores::of(logits));
        if logits[token as usize] - scores.token_lse < floor {
            return Ok(None);
        }
        let mut path = plain.clone();
        path.walk = before;
        path.node = Some(node);
        let (duration, duration_runner_up, duration_margin) = winning_margin(&logits[BLANK + 1..])?;
        let frame = path.walk.frame;
        let (advanced_frames, forced_symbol_limit) = path.walk.advance(false, duration)?;
        path.result.steps.push(StepMargin {
            frame,
            token: token as usize,
            token_runner_up: step.token,
            token_margin: logits[token as usize] - chosen,
            duration,
            duration_runner_up,
            duration_margin,
            advanced_frames,
            forced_symbol_limit,
        });
        self.emit(&mut path, token as usize, prediction_scratch)?;
        path.score = scores.step(logits, token as usize, duration);
        Ok(Some(Branch {
            path,
            node,
            credit: bonus,
            plain_base: plain.score,
            since: 0,
            blanks: 0,
            complete: false,
        }))
    }

    /// One step of a branch. Returns false when the branch is abandoned.
    #[allow(clippy::too_many_arguments)]
    fn step_branch(
        &self,
        encoder: &[f32],
        valid_frames: usize,
        branch: &mut Branch,
        vocabulary: &Vocabulary,
        bonus: f64,
        floor: f32,
        scratch: &mut DecoderScratch,
    ) -> Result<bool, Error> {
        if branch.path.walk.frame >= valid_frames {
            branch.complete = vocabulary.terminal(branch.node);
            return Ok(branch.complete);
        }
        let logits = self.joint_at(encoder, &branch.path, &mut scratch.joint)?;
        let (best, runner_up, _) = winning_margin(&logits[..=BLANK])?;
        let scores = Scores::of(logits);
        let child = vocabulary
            .children(branch.node)
            .iter()
            .copied()
            .filter(|&(t, _)| logits[t as usize] - scores.token_lse >= floor)
            .max_by(|a, b| logits[a.0 as usize].total_cmp(&logits[b.0 as usize]));
        let (duration, duration_runner_up, duration_margin) = winning_margin(&logits[BLANK + 1..])?;
        let frame = branch.path.walk.frame;
        let (token, credit) = match child {
            Some((t, _))
                if t as usize == best
                    || f64::from(logits[t as usize]) + bonus > f64::from(logits[best]) =>
            {
                (t as usize, bonus)
            }
            _ if best == BLANK => (BLANK, 0.0),
            _ => {
                branch.complete = vocabulary.terminal(branch.node) && vocabulary.ends_word(best);
                return Ok(branch.complete);
            }
        };
        if token == BLANK {
            branch.blanks += 1;
            if branch.blanks > MAX_BRANCH_BLANKS {
                branch.complete = vocabulary.terminal(branch.node);
                return Ok(branch.complete);
            }
        } else {
            branch.blanks = 0;
        }
        let (advanced_frames, forced_symbol_limit) =
            branch.path.walk.advance(token == BLANK, duration)?;
        branch.path.result.steps.push(StepMargin {
            frame,
            token,
            token_runner_up: if token == best { runner_up } else { best },
            token_margin: logits[token] - logits[if token == best { runner_up } else { best }],
            duration,
            duration_runner_up,
            duration_margin,
            advanced_frames,
            forced_symbol_limit,
        });
        branch.path.score += scores.step(logits, token, duration);
        if token != BLANK {
            self.emit(&mut branch.path, token, &mut scratch.prediction)?;
            branch.node = vocabulary
                .child(branch.node, token as u32)
                .ok_or(Error::Shape)?;
            branch.credit += credit;
            branch.path.node = Some(branch.node);
        }
        Ok(true)
    }
}

/// Settles every completed branch the plain path has caught up with (or all of
/// them once the audio is finished). The plain side of each comparison is its
/// score when it first reached the branch's frame (before any symbols it
/// emitted there), or at its last step before that frame, since the branch was
/// spawned. The best winner replaces the plain path and every other
/// branch is dropped with its credit.
fn resolve(
    plain: &mut Path,
    branches: &mut Vec<Branch>,
    history: &[(usize, f64)],
    stats: &mut BiasStats,
    finished: bool,
) {
    let mut winner: Option<(f64, usize)> = None;
    let mut index = 0;
    while index < branches.len() {
        let branch = &branches[index];
        if !branch.complete || !(finished || branch.path.walk.frame <= plain.walk.frame) {
            index += 1;
            continue;
        }
        let frame = branch.path.walk.frame;
        let steps = history.get(branch.since..).unwrap_or_default();
        let before = steps.partition_point(|&(f, _)| f < frame);
        let plain_score = steps
            .get(before)
            .filter(|&&(f, _)| f == frame)
            .or_else(|| before.checked_sub(1).map(|i| &steps[i]))
            .map_or(branch.plain_base, |&(_, score)| score);
        let margin = branch.path.score + branch.credit - (plain_score - branch.plain_base);
        if margin > 0.0 && winner.is_none_or(|(best, _)| margin > best) {
            winner = Some((margin, index));
        }
        index += 1;
    }
    if let Some((_, index)) = winner {
        stats.branches_accepted += 1;
        let branch = branches.swap_remove(index);
        let base = branch.plain_base;
        *plain = branch.path;
        plain.score += base;
        branches.clear();
        return;
    }
    branches.retain(|b| !(b.complete && (finished || b.path.walk.frame <= plain.walk.frame)));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(frame: usize, score: f64, token: u32) -> Path {
        Path {
            walk: GreedyWalk {
                frame,
                ..GreedyWalk::default()
            },
            state: PredictorState::default(),
            prediction: Vec::new(),
            result: DecodeResult {
                tokens: vec![token],
                steps: Vec::new(),
            },
            score,
            node: None,
        }
    }

    fn branch(frame: usize, score: f64, token: u32, credit: f64) -> Branch {
        Branch {
            path: path(frame, score, token),
            node: 0,
            credit,
            plain_base: 0.0,
            since: 0,
            blanks: 0,
            complete: true,
        }
    }

    #[test]
    fn plain_is_compared_over_no_more_audio_than_the_branch() {
        let history = [(3, -0.5), (7, -6.0)];
        let mut plain = path(7, -6.0, 1);
        let mut branches = vec![branch(3, -4.0, 2, 3.0)];
        let mut stats = BiasStats::default();
        resolve(&mut plain, &mut branches, &history, &mut stats, false);
        assert_eq!(plain.result.tokens, [1]);
        assert!(branches.is_empty());
        assert_eq!(stats.branches_accepted, 0);
    }

    #[test]
    fn plain_symbols_at_the_branch_frame_are_not_charged_to_plain() {
        let history = [(2, -0.5), (3, -1.0), (3, -6.0)];
        let mut plain = path(3, -6.0, 1);
        let mut branches = vec![branch(3, -3.0, 2, 1.5)];
        let mut stats = BiasStats::default();
        resolve(&mut plain, &mut branches, &history, &mut stats, false);
        assert_eq!(plain.result.tokens, [1]);
        assert_eq!(stats.branches_accepted, 0);
    }

    #[test]
    fn the_best_ready_branch_wins_not_the_first() {
        let history = [(5, -9.0)];
        let mut plain = path(5, -9.0, 1);
        let mut branches = vec![branch(5, -8.0, 2, 1.0), branch(5, -3.0, 3, 1.0)];
        let mut stats = BiasStats::default();
        resolve(&mut plain, &mut branches, &history, &mut stats, false);
        assert_eq!(plain.result.tokens, [3]);
        assert!(branches.is_empty());
        assert_eq!(stats.branches_accepted, 1);
    }

    #[test]
    fn branches_ahead_of_plain_wait_and_incomplete_ones_stay() {
        let history = [(4, -2.0)];
        let mut plain = path(4, -2.0, 1);
        let mut ahead = branch(6, 0.0, 2, 4.0);
        let mut open = branch(2, 0.0, 3, 4.0);
        open.complete = false;
        ahead.since = 0;
        let mut branches = vec![ahead, open];
        let mut stats = BiasStats::default();
        resolve(&mut plain, &mut branches, &history, &mut stats, false);
        assert_eq!(plain.result.tokens, [1]);
        assert_eq!(branches.len(), 2);
    }
}
