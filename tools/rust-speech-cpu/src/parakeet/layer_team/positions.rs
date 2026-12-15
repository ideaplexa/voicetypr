use super::{Aligned, Model, WIDTH};
use std::sync::OnceLock;

/// Encoder frames the projected-position cache covers: 15 s of audio
/// (10 ms features, 8x subsampling).
pub(in crate::parakeet) const CACHED_FRAMES: usize = 188;

/// From 8 frames up every position table spans exactly [-1, 1], the range of
/// the cached table, so both quantise to the same codes.
const MIN_FRAMES: usize = 8;

/// Each layer's `linear_pos` projection of the `CACHED_FRAMES` position table,
/// built on first use. A shorter clip's table is the centred slice of that
/// table and the projection works row by row with one shared range, so the
/// slice of the cached projection carries the bits the clip's own table would.
#[derive(Default)]
pub(in crate::parakeet) struct PositionCache(OnceLock<Option<Vec<Aligned>>>);

impl PositionCache {
    /// The cached positions for a clip of `frames`, building the cache first if
    /// needed. A cancelled build leaves the cache empty for the next clip.
    pub(in crate::parakeet) fn positions(
        &self,
        model: &Model,
        frames: usize,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Option<Positions<'_>> {
        if !(MIN_FRAMES..=CACHED_FRAMES).contains(&frames) {
            return None;
        }
        if self.0.get().is_none() {
            let built = build(model, cancelled).ok()?;
            let _ = self.0.set(built);
        }
        let layers = self.0.get()?.as_deref()?;
        Some(Positions::Projected(Projected { layers, frames }))
    }
}

struct Cancelled;

#[cfg(target_arch = "x86_64")]
fn build(
    model: &Model,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Option<Vec<Aligned>>, Cancelled> {
    let Some((table, range)) = super::position_encoding(CACHED_FRAMES)
        .ok()
        .and_then(|table| {
            let range = crate::kernels::matmul::affine::shared_extrema(&table).ok()?;
            Some((table, range))
        })
        .filter(|(_, range)| *range == (-1.0, 1.0))
    else {
        return Ok(None);
    };
    let mut layers = Vec::with_capacity(24);
    for layer in 0..24 {
        if cancelled() {
            return Err(Cancelled);
        }
        let Ok(projected) =
            super::Team::new(model, layer).and_then(|team| team.project_positions(&table, range))
        else {
            return Ok(None);
        };
        if projected.len() != table.len() {
            return Ok(None);
        }
        let mut kept = Aligned::new(projected.len());
        kept.as_mut().copy_from_slice(&projected);
        layers.push(kept);
    }
    Ok(Some(layers))
}

#[cfg(not(target_arch = "x86_64"))]
fn build(_: &Model, _: &(dyn Fn() -> bool + Sync)) -> Result<Option<Vec<Aligned>>, Cancelled> {
    Ok(None)
}

/// The relative positions the encoder layers attend with.
#[derive(Clone, Copy)]
pub(in crate::parakeet) enum Positions<'a> {
    Table(&'a [f32]),
    Projected(Projected<'a>),
}

#[derive(Clone, Copy)]
pub(in crate::parakeet) struct Projected<'a> {
    layers: &'a [Aligned],
    frames: usize,
}

impl<'a> Positions<'a> {
    pub(super) fn layer(self, layer: usize) -> LayerPositions<'a> {
        match self {
            Self::Table(table) => LayerPositions::Table(table),
            Self::Projected(Projected { layers, frames }) => {
                let start = (CACHED_FRAMES - frames) * WIDTH;
                LayerPositions::Projected(&layers[layer][start..start + (2 * frames - 1) * WIDTH])
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum LayerPositions<'a> {
    Table(&'a [f32]),
    Projected(&'a [f32]),
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::super::{position_encoding, Pool, Team};
    use super::*;
    use crate::kernels::matmul::{self, affine::shared_extrema, affine::AffineWeights};
    use crate::weights::{Tensor, TensorData, Weights};
    use std::sync::Arc;

    fn data(len: usize, seed: u32) -> Vec<f32> {
        let mut state = seed;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 8) as f32 / (1 << 24) as f32 * 1.8 - 0.9
            })
            .collect()
    }

    fn bits(values: &[f32]) -> Vec<u32> {
        values.iter().map(|x| x.to_bits()).collect()
    }

    fn avx2_available() -> bool {
        let available = matmul::fast::available(matmul::Backend::Avx2);
        if !available {
            eprintln!("skipped: position cache tests need AVX2 and FMA");
        }
        available
    }

    fn affine(seed: usize) -> Tensor {
        let codes: Vec<u8> = (0..WIDTH * WIDTH)
            .map(|i| ((i * 131 + i / WIDTH * 5 + seed * 17) % 128) as u8)
            .collect();
        let scales: Vec<f32> = (0..WIDTH)
            .map(|i| (1 + (i + seed) % 7) as f32 * 0.0007)
            .collect();
        let zero_points: Vec<u8> = (0..WIDTH)
            .map(|i| (40 + (i * 19 + seed) % 48) as u8)
            .collect();
        Tensor {
            shape: vec![WIDTH, WIDTH],
            data: TensorData::PackedAffine(
                AffineWeights::pack_range(&codes, &scales, &zero_points, WIDTH, 64, true).unwrap(),
            ),
        }
    }

    fn f32_tensor(rows: usize) -> Tensor {
        let values = data(rows * WIDTH, 7).iter().map(|v| v * 0.05).collect();
        Tensor {
            shape: vec![rows, WIDTH],
            data: TensorData::F32(Arc::new(matmul::F32Weights::new(values).unwrap())),
        }
    }

    /// Every layer's `linear_pos`, with layer 17 in U8 or F32 as packs may hold it.
    fn model(workers: u32, layer17_f32: bool) -> Model {
        model_with(workers, layer17_f32.then(|| f32_tensor(WIDTH)))
    }

    fn model_with(workers: u32, mut layer17: Option<Tensor>) -> Model {
        let tensors = (0..24)
            .map(|layer| {
                let tensor = match (layer == 17).then(|| layer17.take()).flatten() {
                    Some(tensor) => tensor,
                    None => affine(layer),
                };
                (
                    format!("encoder.layers.{layer}.self_attn.linear_pos.weight"),
                    tensor,
                )
            })
            .collect();
        Model {
            weights: Weights::from_tensors(tensors),
            max_samples: 0,
            pool: Pool::new(workers).unwrap(),
            #[cfg(feature = "arm-bench")]
            w8_backend: None,
            #[cfg(feature = "arm-bench")]
            int8_sme: false,
            f32_tier: matmul::F32Tier::Neon,
            gate_memo: super::super::super::gate_memo::GateMemo::new(0),
            positions: PositionCache::default(),
        }
    }

    #[test]
    fn position_projection_of_a_row_slice_is_the_slice_of_the_projection() {
        if !avx2_available() {
            return;
        }
        let rows = 40;
        let mut input = data(rows * WIDTH, 5);
        for row in input.chunks_exact_mut(WIDTH) {
            row[3] = -1.0;
            row[WIDTH - 2] = 1.0;
        }
        for workers in [1, 4] {
            for layer17_f32 in [false, true] {
                let model = model(workers, layer17_f32);
                model.run(|| {
                    for layer in [0, 17] {
                        let team = Team::new(&model, layer).unwrap();
                        let full = team.project_positions(&input, (-1.0, 1.0)).unwrap();
                        for count in 1..=13 {
                            for first in [0, 1, 5, 6, rows - count] {
                                let part = &input[first * WIDTH..(first + count) * WIDTH];
                                let sliced = team.project_positions(part, (-1.0, 1.0)).unwrap();
                                assert_eq!(
                                    bits(&sliced),
                                    bits(&full[first * WIDTH..(first + count) * WIDTH]),
                                    "workers {workers} layer {layer} f32 {layer17_f32} rows {first}+{count}"
                                );
                            }
                        }
                    }
                });
            }
        }
    }

    #[test]
    fn cached_positions_match_projecting_each_clip_table_on_both_sides_of_the_bounds() {
        if !avx2_available() {
            return;
        }
        for frames in 1..=CACHED_FRAMES + 2 {
            let range = shared_extrema(&position_encoding(frames).unwrap()).unwrap();
            assert_eq!(
                range == (-1.0, 1.0),
                frames >= MIN_FRAMES,
                "frames {frames}"
            );
        }
        for workers in [1, 4] {
            for layer17_f32 in [false, true] {
                let model = model(workers, layer17_f32);
                model.run(|| {
                    for frames in [
                        1,
                        MIN_FRAMES - 1,
                        MIN_FRAMES,
                        9,
                        52,
                        146,
                        CACHED_FRAMES - 1,
                        CACHED_FRAMES,
                        CACHED_FRAMES + 1,
                        403,
                    ] {
                        let cached = model.positions.positions(&model, frames, &|| false);
                        assert_eq!(
                            cached.is_some(),
                            (MIN_FRAMES..=CACHED_FRAMES).contains(&frames),
                            "frames {frames}"
                        );
                        let Some(cached) = cached else { continue };
                        let table = position_encoding(frames).unwrap();
                        let range = shared_extrema(&table).unwrap();
                        for layer in 0..24 {
                            let LayerPositions::Projected(rows) = cached.layer(layer) else {
                                panic!("cached positions must stay projected");
                            };
                            let team = Team::new(&model, layer).unwrap();
                            let own = team.project_positions(&table, range).unwrap();
                            assert_eq!(
                                bits(rows),
                                bits(&own),
                                "workers {workers} f32 {layer17_f32} frames {frames} layer {layer}"
                            );
                        }
                    }
                });
            }
        }
    }

    #[test]
    fn a_projection_of_another_width_leaves_every_clip_on_its_own_table() {
        if !avx2_available() {
            return;
        }
        let model = model_with(4, Some(f32_tensor(WIDTH + 16)));
        model.run(|| assert!(model.positions.positions(&model, 100, &|| false).is_none()));
    }

    #[test]
    fn a_cancelled_build_caches_nothing_and_the_next_clip_builds() {
        if !avx2_available() {
            return;
        }
        let model = model(4, false);
        model.run(|| {
            let calls = std::sync::atomic::AtomicUsize::new(0);
            let late = || calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 5;
            assert!(model.positions.positions(&model, 100, &late).is_none());
            assert!(model.positions.0.get().is_none());
            assert!(model.positions.positions(&model, 100, &|| false).is_some());
        });
    }
}
