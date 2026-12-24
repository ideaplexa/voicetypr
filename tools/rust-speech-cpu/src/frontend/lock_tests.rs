//! Weight-free numerical lock for the frontend. A changed digest means the
//! frontend's output bits changed. Do not re-bless without meaning to.
//!
//! The inputs use only integer and IEEE basic operations. The frontend itself is
//! not libm-free: the FFT twiddles come from `crate::math` (the `libm` crate),
//! but each log-mel value goes through the system `f64::ln()` before rounding to
//! `f32`. `locked_log_mels_survive_system_ln_drift` checks that the rounding of
//! these fixtures is stable against a few `f64` ULPs of difference in `ln()`.

use super::*;

/// Bhaskara sine approximation of `sin(2π · phase / period)`.
fn wave(phase: usize, period: usize) -> f32 {
    let turn = (phase % period) as f32 / period as f32;
    let (half, sign) = if turn < 0.5 {
        (turn * 2.0, 1.0)
    } else {
        (turn * 2.0 - 1.0, -1.0)
    };
    let p = half * (1.0 - half);
    sign * 16.0 * p / (5.0 - 4.0 * p)
}

/// Three tones plus a ramp.
fn pcm(len: usize) -> Vec<f32> {
    (0..len)
        .map(|i| {
            0.4 * wave(i, 73)
                + 0.2 * wave(i * 7, 211)
                + 0.1 * wave(i, 5)
                + 0.2 * ((i % 4_000) as f32 / 4_000.0 - 0.5)
        })
        .collect()
}

/// Periodic Hann shape.
fn window() -> Vec<f32> {
    (0..400)
        .map(|i| {
            let s = wave(i, 800);
            s * s
        })
        .collect()
}

/// 128 non-negative triangles over 257 bins.
fn filterbank() -> Vec<f32> {
    (0..128 * 257_usize)
        .map(|i| {
            let (mel, bin) = (i / 257, i % 257);
            let distance = bin.abs_diff(1 + mel * 253 / 127);
            4_usize.saturating_sub(distance) as f32 / 16.0
        })
        .collect()
}

fn hex(values: &[f32]) -> String {
    let bytes: Vec<u8> = values
        .iter()
        .flat_map(|v| v.to_bits().to_le_bytes())
        .collect();
    crate::weights::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn frontend(mode: ReferenceMode) -> Frontend {
    Frontend::new(Config::parakeet(mode), &window(), &filterbank()).unwrap()
}

#[test]
fn fixtures_are_unchanged() {
    assert_eq!(
        [hex(&pcm(16_000)), hex(&window()), hex(&filterbank())],
        [
            "f5354f5d2dd0a4c163ca694416e9d2d294c3c936cb0af9835f3a715fd43131c9",
            "aea66bf4866baf499d0e5875e3f7be363c7d3e0ccf0513adbde245fff78f2d2d",
            "934e3b37c854a189deb943e159f0e049b51f64a464dd20d8c50a30ccb41cc9c3"
        ]
    );
}

/// (samples, frames, feature digest). Lengths 4_959 and 4_960 straddle the
/// serial/parallel threshold of 32 frames.
fn check(mode: ReferenceMode, cases: &[(usize, usize, &str)]) {
    let mut frontend = frontend(mode);
    let mut actual = Vec::new();
    for &(len, frames, _) in cases {
        let features = frontend.process(&pcm(len)).unwrap();
        assert_eq!(features.raw_frames, frames, "{mode:?} {len}");
        assert_eq!(features.valid_frames, frames, "{mode:?} {len}");
        assert_eq!(features.padded_frames, frames, "{mode:?} {len}");
        assert_eq!(features.data.len(), frames * 128, "{mode:?} {len}");
        // Unlike the Cohere frontend, neither shipped mode zeroes the last row.
        assert!(
            features.data[(frames - 1) * 128..]
                .iter()
                .any(|&x| x != 0.0),
            "{mode:?} {len}"
        );
        actual.push((len, frames, hex(&features.data)));
    }
    let expected: Vec<_> = cases
        .iter()
        .map(|&(len, frames, digest)| (len, frames, digest.to_owned()))
        .collect();
    assert_eq!(actual, expected, "{mode:?}");
}

#[test]
fn ggml_pinned_output_bits_are_locked() {
    check(
        ReferenceMode::GgmlPinned,
        &[
            (
                320,
                3,
                "b49ad8b17adf5877381bfdcf2c1cfc8f1e0d68f0014e5b1103dd1cd8fd6e7efc",
            ),
            (
                1_000,
                7,
                "696243da92ec55e8dda67834be5902e1ada2a69db7796c4068ed36f3e10f3cb3",
            ),
            (
                4_959,
                31,
                "08f1b4a30915d962ffe312dfd8df1e8e90a8c6830a38d3b10b064506bb9a76ca",
            ),
            (
                4_960,
                32,
                "d0ffa28025ad49e553ee65e2208e20cc722308bfc5c2cf9139405ce7e31144d5",
            ),
            (
                16_000,
                101,
                "bc0c26c8de2ed2c60b3b53e7126862454952f87f5f8f52145816ec2faa7e2275",
            ),
        ],
    );
}

#[test]
fn nemo240_output_bits_are_locked() {
    // 257 is the shortest input that can be reflect padded by 256.
    check(
        ReferenceMode::Nemo240,
        &[
            (
                257,
                2,
                "85cf883a40325ca197b0ec8da9230feba40da2502aaabcf3423786be658fe431",
            ),
            (
                320,
                3,
                "e60ad625c502632ea5f430a468436735dc79ab3afc9352e9a7633c36351d0eef",
            ),
            (
                1_000,
                7,
                "fa317754d2145f54b2359ac8f95c867469ac9a462d20a493a2f0629c87bd53ef",
            ),
            (
                4_959,
                31,
                "ef71fdb9f3a79a3d70b929705654ed26f106bf96c15260b5b8343d18e80b0d4f",
            ),
            (
                4_960,
                32,
                "73811a3e0821225a34f159fa87503fd9c8c407e060025cc707ed52917cc82745",
            ),
            (
                16_000,
                101,
                "26bdd7b11b98edb48079f7a5c890fbe69ef198fafaada351c73967c4ff06a290",
            ),
        ],
    );
}

#[test]
fn locked_log_mels_survive_system_ln_drift() {
    for mode in [ReferenceMode::GgmlPinned, ReferenceMode::Nemo240] {
        let mut frontend = frontend(mode);
        // The longest locked input; 4_959 ends off a hop boundary.
        for len in [4_959, 16_000] {
            let samples = pcm(len);
            for frame in 0..=len / 160 {
                frontend.frame_power(&samples, frame);
                for filter in frontend.filterbank.chunks_exact(frontend.power.len()) {
                    let energy: f64 = filter
                        .iter()
                        .zip(&frontend.power)
                        .map(|(&w, &p)| f64::from(w) * f64::from(p))
                        .sum();
                    let log = (energy + f64::from(frontend.config.log_epsilon)).ln();
                    let (mut low, mut high) = (log, log);
                    for _ in 0..4 {
                        low = low.next_down();
                        high = high.next_up();
                    }
                    assert_eq!(
                        (low as f32).to_bits(),
                        (high as f32).to_bits(),
                        "{mode:?} {len} frame {frame}"
                    );
                }
            }
        }
    }
}

#[test]
fn rejections_are_locked() {
    let mut ggml = frontend(ReferenceMode::GgmlPinned);
    let mut nemo = frontend(ReferenceMode::Nemo240);
    for (samples, error) in [(0, Error::EmptyInput), (319, Error::TooShort)] {
        assert_eq!(ggml.process(&pcm(samples)).unwrap_err(), error);
    }
    for (samples, error) in [(0, Error::EmptyInput), (256, Error::ReflectPaddingTooShort)] {
        assert_eq!(nemo.process(&pcm(samples)).unwrap_err(), error);
    }
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut samples = pcm(1_000);
        samples[500] = bad;
        for mode in [&mut ggml, &mut nemo] {
            assert_eq!(mode.process(&samples).unwrap_err(), Error::NonFiniteInput);
        }
    }
}
