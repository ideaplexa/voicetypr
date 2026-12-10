//! Shallow-fusion vocabulary biasing on top of the greedy TDT walk.
//!
//! The plain greedy path always runs exactly as [\`Model::decode\`] does. When a
//! vocabulary token is acoustically plausible and its credit would change the
//! greedy choice, a branch follows that spelling beside the plain path. A branch
//! that leaves the vocabulary before a word ends is dropped with all of its
//! credit. A completed branch replaces the plain path only if its acoustic score
//! plus credit beats the plain path's acoustic score over the same audio.

use super::{
    winning_margin, DecodeResult, Encoded, Error, GreedyWalk, Model, PredictorState, StepMargin,
    BLANK, HIDDEN, WIDTH,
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
    fn joint_at(&self, encoder: &[f32], path: &Path) -> Result<Vec<f32>, Error> {
        let frame = path.walk.frame;
        self.joint_projected(
            &encoder[frame * HIDDEN..(frame + 1) * HIDDEN],
            &path.prediction,
        )
    }

    fn emit(&self, path: &mut Path, token: usize) -> Result<(), Error> {
        path.result.tokens.push(token as u32);
        let (next_prediction, next_state) = self.predict(token, &path.state)?;
        path.state = next_state;
        path.prediction = self.linear("joint.pred", &next_prediction, 1, true)?;
        Ok(())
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
        let (prediction, state) = self.predict(BLANK, &PredictorState::default())?;
        let mut plain = Path {
            walk: GreedyWalk::default(),
            state,
            prediction: self.linear("joint.pred", &prediction, 1, true)?,
            result: DecodeResult::default(),
            score: 0.0,
            node: None,
        };
        let mut branches: Vec<Branch> = Vec::new();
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
            if let Some((index, frame)) = next_branch.filter(|&(_, f)| f < plain.walk.frame) {
                debug_assert!(frame < encoded.valid_frames);
                stats.branch_steps += 1;
                if !self.step_branch(
                    &encoder,
                    encoded.valid_frames,
                    &mut branches[index],
                    vocabulary,
                    bonus,
                    floor,
                )? {
                    branches.swap_remove(index);
                }
                resolve(&mut plain, &mut branches, &mut stats, false);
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
                resolve(&mut plain, &mut branches, &mut stats, true);
                continue;
            }
            let logits = self.joint_at(&encoder, &plain)?;
            let before = plain.walk.clone();
            let step = plain.walk.step(&logits[..=BLANK], &logits[BLANK + 1..])?;
            let mut scores = None;
            if !vocabulary.is_empty() && branches.len() < usize::from(options.max_branches) {
                if let Some(branch) = self.start_branch(
                    &plain,
                    before,
                    &logits,
                    &step,
                    &mut scores,
                    vocabulary,
                    bonus,
                    floor,
                )? {
                    stats.branches_started += 1;
                    branches.push(branch);
                }
            }
            if !branches.is_empty() {
                let scores = scores.get_or_insert_with(|| Scores::of(&logits));
                plain.score += scores.step(&logits, step.token, step.duration);
            }
            let token = step.token;
            plain.result.steps.push(step);
            if token != BLANK {
                self.emit(&mut plain, token)?;
                plain.node = plain
                    .node
                    .and_then(|n| vocabulary.child(n, token as u32))
                    .or_else(|| vocabulary.child(ROOT, token as u32));
            }
            resolve(&mut plain, &mut branches, &mut stats, false);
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
        self.emit(&mut path, token as usize)?;
        path.score = scores.step(logits, token as usize, duration);
        Ok(Some(Branch {
            path,
            node,
            credit: bonus,
            plain_base: plain.score,
            blanks: 0,
            complete: false,
        }))
    }

    /// One step of a branch. Returns false when the branch is abandoned.
    fn step_branch(
        &self,
        encoder: &[f32],
        valid_frames: usize,
        branch: &mut Branch,
        vocabulary: &Vocabulary,
        bonus: f64,
        floor: f32,
    ) -> Result<bool, Error> {
        if branch.path.walk.frame >= valid_frames {
            branch.complete = vocabulary.terminal(branch.node);
            return Ok(branch.complete);
        }
        let logits = self.joint_at(encoder, &branch.path)?;
        let (best, runner_up, _) = winning_margin(&logits[..=BLANK])?;
        let scores = Scores::of(&logits);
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
        branch.path.score += scores.step(&logits, token, duration);
        if token != BLANK {
            self.emit(&mut branch.path, token)?;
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
/// them once the audio is finished). The best-scoring winner replaces the
/// plain path and every other branch is dropped with its credit.
fn resolve(plain: &mut Path, branches: &mut Vec<Branch>, stats: &mut BiasStats, finished: bool) {
    let mut index = 0;
    while index < branches.len() {
        let branch = &branches[index];
        if !branch.complete || !(finished || branch.path.walk.frame <= plain.walk.frame) {
            index += 1;
            continue;
        }
        let branch = branches.swap_remove(index);
        if branch.path.score + branch.credit > plain.score - branch.plain_base {
            stats.branches_accepted += 1;
            let base = branch.plain_base;
            *plain = branch.path;
            plain.score += base;
            branches.clear();
            return;
        }
    }
}
