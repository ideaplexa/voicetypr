//! Model-gated: needs the compact packs and the private 100-clip router corpus
//! (see `common`). Run with `--features test-fixtures`.
#![cfg(feature = "test-fixtures")]

mod common;

use common::{model, router, PACKS, ROUTERS};

pub const SEED: u64 = 20_261_211;
pub const REPLICATES: usize = 10_000;

/// REF emits 5,383 (V3) and 5,396 (Ultra) f32-input tokens on these clips; a
/// run far below that is broken and must fail rather than pass as 0/0.
pub const MIN_TOKENS: u32 = 5_000;

/// REF's per-clip f32-vs-s16 token edits and f32-input token counts on the
/// router-100 clips, as (runtime_id, edits, tokens). Receipt:
/// ultra-review/fix/ref-router-token-per-clip.json
/// (sha256 b303a821288a6de97bbe1d619e65d2dc2d02babf323d6e815d6b8c2c5cf38942).
pub const REF_V3: [(u32, u32, u32); 100] = [
    (0, 0, 42),
    (1, 0, 37),
    (2, 3, 90),
    (3, 0, 50),
    (4, 0, 32),
    (5, 0, 57),
    (6, 0, 25),
    (7, 0, 60),
    (8, 0, 65),
    (9, 0, 46),
    (10, 0, 64),
    (11, 0, 72),
    (12, 0, 48),
    (13, 0, 128),
    (14, 0, 48),
    (15, 3, 62),
    (16, 0, 59),
    (17, 0, 42),
    (18, 2, 85),
    (19, 0, 44),
    (20, 0, 59),
    (21, 0, 46),
    (22, 0, 63),
    (23, 2, 44),
    (24, 0, 47),
    (25, 0, 44),
    (26, 0, 51),
    (27, 0, 47),
    (28, 4, 42),
    (29, 0, 34),
    (30, 0, 22),
    (31, 0, 38),
    (32, 0, 39),
    (33, 0, 47),
    (34, 0, 30),
    (35, 0, 41),
    (36, 0, 88),
    (37, 0, 52),
    (38, 0, 64),
    (39, 1, 38),
    (40, 0, 52),
    (41, 2, 42),
    (42, 0, 37),
    (43, 0, 22),
    (44, 3, 38),
    (45, 0, 82),
    (46, 0, 38),
    (47, 6, 56),
    (48, 1, 40),
    (49, 2, 62),
    (50, 0, 76),
    (51, 0, 38),
    (52, 0, 39),
    (53, 0, 54),
    (54, 0, 69),
    (55, 4, 47),
    (56, 0, 42),
    (57, 0, 34),
    (58, 0, 32),
    (59, 0, 38),
    (60, 0, 73),
    (61, 0, 37),
    (62, 0, 51),
    (63, 1, 63),
    (64, 0, 46),
    (65, 0, 56),
    (66, 0, 55),
    (67, 0, 58),
    (68, 0, 85),
    (69, 1, 51),
    (70, 1, 42),
    (71, 0, 28),
    (72, 0, 79),
    (73, 0, 64),
    (74, 0, 113),
    (75, 0, 47),
    (76, 0, 38),
    (77, 0, 69),
    (78, 0, 82),
    (79, 0, 34),
    (80, 0, 53),
    (81, 0, 80),
    (82, 1, 71),
    (83, 0, 39),
    (84, 1, 42),
    (85, 0, 48),
    (86, 0, 66),
    (87, 0, 50),
    (88, 0, 28),
    (89, 0, 109),
    (90, 0, 47),
    (91, 0, 61),
    (92, 0, 45),
    (93, 0, 56),
    (94, 4, 41),
    (95, 0, 89),
    (96, 2, 70),
    (97, 0, 41),
    (98, 0, 70),
    (99, 0, 76),
];
pub const REF_ULTRA: [(u32, u32, u32); 100] = [
    (0, 0, 42),
    (1, 0, 38),
    (2, 0, 88),
    (3, 1, 51),
    (4, 0, 32),
    (5, 0, 57),
    (6, 0, 23),
    (7, 0, 62),
    (8, 0, 65),
    (9, 0, 46),
    (10, 0, 64),
    (11, 0, 72),
    (12, 1, 50),
    (13, 0, 128),
    (14, 0, 48),
    (15, 0, 64),
    (16, 0, 59),
    (17, 0, 42),
    (18, 4, 85),
    (19, 0, 44),
    (20, 0, 59),
    (21, 0, 46),
    (22, 0, 62),
    (23, 0, 45),
    (24, 2, 47),
    (25, 0, 44),
    (26, 0, 52),
    (27, 0, 48),
    (28, 1, 41),
    (29, 0, 34),
    (30, 0, 23),
    (31, 0, 38),
    (32, 0, 39),
    (33, 0, 47),
    (34, 0, 30),
    (35, 0, 42),
    (36, 0, 89),
    (37, 0, 53),
    (38, 0, 64),
    (39, 0, 37),
    (40, 0, 54),
    (41, 0, 42),
    (42, 0, 37),
    (43, 0, 22),
    (44, 0, 38),
    (45, 0, 81),
    (46, 0, 38),
    (47, 2, 55),
    (48, 0, 41),
    (49, 0, 63),
    (50, 0, 76),
    (51, 0, 38),
    (52, 0, 39),
    (53, 0, 54),
    (54, 0, 69),
    (55, 0, 47),
    (56, 0, 42),
    (57, 0, 34),
    (58, 0, 32),
    (59, 0, 38),
    (60, 0, 74),
    (61, 0, 37),
    (62, 0, 51),
    (63, 0, 63),
    (64, 2, 45),
    (65, 0, 56),
    (66, 0, 53),
    (67, 0, 58),
    (68, 0, 84),
    (69, 1, 51),
    (70, 0, 41),
    (71, 0, 27),
    (72, 3, 79),
    (73, 0, 64),
    (74, 0, 113),
    (75, 0, 47),
    (76, 0, 38),
    (77, 0, 69),
    (78, 0, 83),
    (79, 0, 35),
    (80, 0, 53),
    (81, 0, 80),
    (82, 0, 71),
    (83, 0, 39),
    (84, 0, 42),
    (85, 1, 49),
    (86, 0, 66),
    (87, 0, 50),
    (88, 0, 28),
    (89, 0, 111),
    (90, 0, 47),
    (91, 2, 60),
    (92, 0, 45),
    (93, 0, 56),
    (94, 1, 41),
    (95, 0, 91),
    (96, 1, 70),
    (97, 2, 43),
    (98, 0, 70),
    (99, 0, 76),
];

pub fn edits(a: &[u32], b: &[u32]) -> u32 {
    let mut row: Vec<u32> = (0..=b.len() as u32).collect();
    for (i, x) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i as u32 + 1;
        for (j, y) in b.iter().enumerate() {
            let next = (row[j + 1] + 1)
                .min(row[j] + 1)
                .min(diagonal + u32::from(x != y));
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// Two-sided 95% percentile interval of rate(own) - rate(REF), where rate is
/// summed edits over summed f32-input tokens. Each replicate draws the same
/// clips with replacement for both arms (SplitMix64 seeded with `SEED`,
/// rejection-sampled indices); percentiles interpolate linearly.
pub fn interval(own: &[(u32, u32)], reference: &[(u32, u32)]) -> (f64, f64) {
    assert_eq!(own.len(), reference.len());
    let mut state = SEED;
    let mut next = || {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let n = own.len() as u64;
    let limit = u64::MAX - u64::MAX % n;
    let mut differences = Vec::with_capacity(REPLICATES);
    for _ in 0..REPLICATES {
        let mut sums = [0u64; 4];
        for _ in 0..n {
            let i = loop {
                let x = next();
                if x < limit {
                    break (x % n) as usize;
                }
            };
            for (sum, value) in
                sums.iter_mut()
                    .zip([own[i].0, own[i].1, reference[i].0, reference[i].1])
            {
                *sum += u64::from(value);
            }
        }
        differences.push(sums[0] as f64 / sums[1] as f64 - sums[2] as f64 / sums[3] as f64);
    }
    differences.sort_by(f64::total_cmp);
    let percentile = |q: f64| {
        let position = q / 100.0 * (differences.len() - 1) as f64;
        let low = position.floor() as usize;
        let high = position.ceil() as usize;
        differences[low] + (differences[high] - differences[low]) * (position - low as f64)
    };
    (percentile(2.5), percentile(97.5))
}

/// Definition corrected by the Captain on 2026-12-11 after the first numbers
/// were seen: the original point-estimate comparison on 100 clips compared two
/// noise-level counts. The accuracy gates (error gate and tail guard on a
/// fresh frozen 300-clip s16 pass) are unchanged and remain the judges.
///
/// Own must not be measurably more input-sensitive than REF on router-100: the
/// seeded paired bootstrap interval of rate(own) - rate(REF) must include zero
/// or lie below it.
#[test]
#[ignore = "requires the compact packs and the private router-100 corpus"]
fn s16_and_f32_inputs_agree_on_router_tokens_within_reference_rate() {
    let [(_, f32_variable, f32_sha), (_, s16_variable, s16_sha)] = ROUTERS;
    let (Some(f32_router), Some(s16_router)) =
        (router(f32_variable, f32_sha), router(s16_variable, s16_sha))
    else {
        return;
    };
    for ((name, variable, sha256), reference) in PACKS.into_iter().zip([REF_V3, REF_ULTRA]) {
        let Some(model) = model(name, variable, sha256) else {
            continue;
        };
        let mut own = Vec::new();
        for ((a, b), (id, _, _)) in f32_router.rows.iter().zip(&s16_router.rows).zip(reference) {
            assert!(a["runtime_id"] == id && b["runtime_id"] == id);
            let f = model
                .transcribe_compact(&f32_router.samples(a), &|| false)
                .unwrap();
            let s = model
                .transcribe_compact(&s16_router.samples(b), &|| false)
                .unwrap();
            own.push((edits(&f.tokens, &s.tokens), f.tokens.len() as u32));
        }
        let reference: Vec<_> = reference.iter().map(|&(_, e, t)| (e, t)).collect();
        let count = |arm: &[(u32, u32)]| {
            let (e, t) = arm.iter().fold((0, 0), |(e, t), &(a, b)| (e + a, t + b));
            (e, t, arm.iter().filter(|&&(e, _)| e > 0).count())
        };
        let (_, tokens, _) = count(&own);
        assert!(
            tokens >= MIN_TOKENS,
            "{variable}: only {tokens} f32-input tokens on router-100"
        );
        let (low, high) = interval(&own, &reference);
        eprintln!(
            "{variable}: own {:?} vs REF {:?} (edits, tokens, clips that differ); own - REF 95% [{low:+.5}, {high:+.5}]",
            count(&own),
            count(&reference)
        );
        assert!(
            low <= 0.0,
            "{variable}: own is measurably more input-sensitive than REF: [{low:+.5}, {high:+.5}]"
        );
    }
}
