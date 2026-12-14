//! Relative-position attention core on the SME2 f32 GEMM.
//!
//! Every product is the in-order fused chain from zero that `fast_attention` computes, and
//! the score, shift, scale, mask and softmax steps are the same operations in the same order,
//! so contexts are bit-identical to the NEON FAST path.

use super::{Error, WIDTH};
use crate::kernels::{matmul::sme, ops::fast::FastOps};

pub(super) const HEADS: usize = 8;
pub(super) const HEAD_DIM: usize = WIDTH / HEADS;
const SCALE: f32 = 11.313_708;

pub(super) struct SmeAttention {
    keys: Vec<sme::Panel>,
    positions: Vec<sme::Panel>,
    values: Vec<sme::Panel>,
    frames: usize,
    valid: usize,
}

#[derive(Default)]
pub(super) struct Scratch {
    queries: Vec<f32>,
    content: Vec<f32>,
    position: Vec<f32>,
    probabilities: Vec<f32>,
}

impl SmeAttention {
    pub(super) fn new(
        k: &[f32],
        p: &[f32],
        v: &[f32],
        frames: usize,
        valid: usize,
    ) -> Result<Self, Error> {
        let positions = (2 * frames).checked_sub(1).ok_or(Error::Shape)?;
        if valid == 0
            || valid > frames
            || k.len() != frames * WIDTH
            || v.len() != frames * WIDTH
            || p.len() != positions * WIDTH
        {
            return Err(Error::Shape);
        }
        let mut transposed = vec![0.0; HEAD_DIM * valid];
        let mut packed = Self {
            keys: Vec::with_capacity(HEADS),
            positions: Vec::with_capacity(HEADS),
            values: Vec::with_capacity(HEADS),
            frames,
            valid,
        };
        for head in 0..HEADS {
            let start = head * HEAD_DIM;
            packed
                .keys
                .push(sme::pack_strided(&k[start..], WIDTH, valid, HEAD_DIM)?);
            packed
                .positions
                .push(sme::pack_strided(&p[start..], WIDTH, positions, HEAD_DIM)?);
            for (s, row) in v.chunks_exact(WIDTH).take(valid).enumerate() {
                for (d, &x) in row[start..start + HEAD_DIM].iter().enumerate() {
                    transposed[d * valid + s] = x;
                }
            }
            packed.values.push(sme::pack(&transposed, HEAD_DIM, valid)?);
        }
        Ok(packed)
    }

    /// One head's context for query rows `0..valid`, written `HEAD_DIM` wide into `out`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn head(
        &self,
        q: &[f32],
        u: &[f32],
        b: &[f32],
        head: usize,
        fast: &FastOps,
        scratch: &mut Scratch,
        out: &mut [f32],
    ) -> Result<(), Error> {
        let (frames, valid) = (self.frames, self.valid);
        let positions = 2 * frames - 1;
        if head >= HEADS
            || q.len() != frames * WIDTH
            || u.len() != WIDTH
            || b.len() != WIDTH
            || out.len() != valid * HEAD_DIM
        {
            return Err(Error::Shape);
        }
        let start = head * HEAD_DIM;
        let Scratch {
            queries,
            content,
            position,
            probabilities,
        } = scratch;
        resize(queries, valid * HEAD_DIM);
        resize(content, valid * frames);
        resize(position, valid * positions);
        resize(probabilities, valid * frames);

        for (bias, product, panel, width) in [
            (u, &mut *content, &self.keys[head], frames),
            (b, &mut *position, &self.positions[head], positions),
        ] {
            for (row, query) in queries
                .chunks_exact_mut(HEAD_DIM)
                .zip(q.chunks_exact(WIDTH))
            {
                for ((x, &a), &c) in row
                    .iter_mut()
                    .zip(&query[start..start + HEAD_DIM])
                    .zip(&bias[start..start + HEAD_DIM])
                {
                    *x = a + c;
                }
            }
            sme::gemm_strided(queries, HEAD_DIM, valid, panel, product, width)?;
        }
        for (t, row) in content.chunks_exact_mut(frames).enumerate() {
            let shifted = &position[t * positions + frames - 1 - t..][..valid];
            for (score, &p) in row[..valid].iter_mut().zip(shifted) {
                *score = (*score + p) / SCALE;
            }
            row[valid..].fill(f32::NEG_INFINITY);
        }
        fast.softmax_into(content, frames, probabilities)?;
        sme::gemm_strided(
            probabilities,
            frames,
            valid,
            &self.values[head],
            out,
            HEAD_DIM,
        )?;
        Ok(())
    }
}

fn resize(buffer: &mut Vec<f32>, len: usize) {
    buffer.clear();
    buffer.resize(len, 0.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parakeet::fast_attention::{FastAttention, QUERY_TILE};

    fn fill(len: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((state >> 8) as f32 / 8_388_608.0 - 1.0) * 1.5
            })
            .collect()
    }

    #[test]
    fn contexts_match_fast_attention_bits() {
        if !sme::available() {
            return;
        }
        let fast = FastOps::new().unwrap();
        for (frames, valid) in [(1, 1), (5, 5), (37, 30), (136, 136), (70, 33)] {
            let [q, k, v] = [3, 5, 7].map(|seed| fill(frames * WIDTH, seed));
            let p = fill((2 * frames - 1) * WIDTH, 11);
            let [u, b] = [13, 17].map(|seed| fill(WIDTH, seed));

            let neon = FastAttention::new(&k, &p, &v, frames, valid).unwrap();
            let mut expected = vec![0.0; frames * WIDTH];
            let mut scores = vec![0.0; QUERY_TILE * frames];
            let mut probabilities = vec![0.0; scores.len()];
            for t in (0..valid).step_by(QUERY_TILE) {
                let len = (valid - t).min(QUERY_TILE) * frames;
                for head in 0..HEADS {
                    neon.scores(&q, &u, &b, t, head, &mut scores[..len]);
                    for row in scores[..len].chunks_exact_mut(frames) {
                        row[valid..].fill(f32::NEG_INFINITY);
                    }
                    fast.softmax_into(&scores[..len], frames, &mut probabilities[..len])
                        .unwrap();
                    neon.av(&probabilities[..len], t, head, &mut expected);
                }
            }

            let sme = SmeAttention::new(&k, &p, &v, frames, valid).unwrap();
            let mut scratch = Scratch::default();
            let mut out = vec![0.0; valid * HEAD_DIM];
            for head in 0..HEADS {
                sme.head(&q, &u, &b, head, &fast, &mut scratch, &mut out)
                    .unwrap();
                for (t, row) in out.chunks_exact(HEAD_DIM).enumerate() {
                    let want = &expected[t * WIDTH + head * HEAD_DIM..][..HEAD_DIM];
                    assert_eq!(
                        row.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                        want.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                        "frames={frames} valid={valid} head={head} t={t}"
                    );
                }
            }
        }
    }
}
