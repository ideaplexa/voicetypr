use super::{ops, Error, WIDTH};

#[allow(clippy::too_many_arguments)]
pub(super) fn context(
    q: &[f32],
    k: &[f32],
    v: &[f32],
    p: &[f32],
    u: &[f32],
    b: &[f32],
    frames: usize,
    valid: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<f32>, Error> {
    use rayon::prelude::*;
    let positions = frames * 2 - 1;
    let mut kt = vec![0.0; k.len()];
    let mut pt = vec![0.0; p.len()];
    for d in 0..WIDTH {
        for s in 0..frames {
            kt[d * frames + s] = k[s * WIDTH + d];
        }
        for s in 0..positions {
            pt[d * positions + s] = p[s * WIDTH + d];
        }
    }
    let mut output = vec![0.0; frames * WIDTH];
    output[..valid * WIDTH]
        .par_chunks_exact_mut(WIDTH)
        .enumerate()
        .try_for_each_init(
            || {
                (
                    vec![-10_000.0; frames],
                    vec![0.0; frames],
                    vec![0.0; valid],
                    vec![0.0; valid],
                )
            },
            |(scores, probabilities, ac, bd), (t, row)| {
                if cancelled() {
                    return Err(Error::Cancelled);
                }
                for head in 0..8 {
                    let start = head * 128;
                    ac.fill(0.0);
                    bd.fill(0.0);
                    for d in start..start + 128 {
                        let qa = q[t * WIDTH + d] + u[d];
                        let qb = q[t * WIDTH + d] + b[d];
                        let ks = &kt[d * frames..][..valid];
                        let ps = &pt[d * positions + frames - 1 - t..][..valid];
                        for s in 0..valid {
                            ac[s] += qa * ks[s];
                            bd[s] += qb * ps[s];
                        }
                    }
                    for s in 0..valid {
                        scores[s] = (ac[s] + bd[s]) / 128.0_f32.sqrt();
                    }
                    ops::softmax_into(scores, frames, probabilities)?;
                    let dst = &mut row[start..start + 128];
                    for s in 0..valid {
                        let src = &v[s * WIDTH + start..][..128];
                        for d in 0..128 {
                            dst[d] += probabilities[s] * src[d];
                        }
                    }
                }
                Ok(())
            },
        )?;
    Ok(output)
}
