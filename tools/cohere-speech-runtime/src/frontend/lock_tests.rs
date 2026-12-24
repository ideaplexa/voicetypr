//! Weight-free numerical lock for the Nano frontend. Every input is built from
//! integer and IEEE basic operations (no libm), so a changed digest means the
//! frontend's output bits changed. Do not re-bless without meaning to.
//!
//! The dither and the log-mel output go through the system `f32` libm, so their
//! digests are pinned on macOS arm64, the only platform the runtime ships on.
//! Shapes, masks and rejections are checked everywhere.

use super::*;
use sha2::{Digest, Sha256};

const PINNED: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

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
    (0..WINDOW_SIZE)
        .map(|i| {
            let s = wave(i, 2 * WINDOW_SIZE);
            s * s
        })
        .collect()
}

/// 128 non-negative triangles over 257 bins.
fn filterbank() -> Vec<f32> {
    (0..MEL_BINS * FREQUENCY_BINS)
        .map(|i| {
            let (mel, bin) = (i / FREQUENCY_BINS, i % FREQUENCY_BINS);
            let distance = bin.abs_diff(1 + mel * 253 / 127);
            4_usize.saturating_sub(distance) as f32 / 16.0
        })
        .collect()
}

fn hex(values: &[f32]) -> String {
    let mut hash = Sha256::new();
    for value in values {
        hash.update(value.to_bits().to_le_bytes());
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn frontend() -> Frontend {
    Frontend::new(&window(), &filterbank()).unwrap()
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

#[test]
fn output_bits_frames_and_mask_are_locked() {
    let frontend = frontend();
    // (samples, frames, dithered digest, zero-dither digest)
    let cases = [
        (
            320,
            3,
            "4fe6c1c4a583abda65c1d397604c32a443af013a434604cb7e21dfb866d9dec2",
            "a5600bf5c93afee745d0abfd5c67ab7a56a545fbd7e2820f33a3b1aa895b2a27",
        ),
        (
            321,
            3,
            "c5977922dee18ff5c2e68509050035d92b437d84cf0df73e3e8d96c7987f6ca3",
            "a1fa491b569190b446b9be415c11deabef8116e07cb083c8a6f711f9f138a429",
        ),
        (
            1_000,
            7,
            "b78eaaa0ca747063b1f0106ce0de2e24349658bb832bc293fc78ab949592393e",
            "f2fab129079795d1a909a51c689002eccda8fec090255ddc5f72f0ace1a3f4bd",
        ),
        (
            16_000,
            101,
            "66d526d0b8f5c6d956597caaa792df855b68e8b2b254a6cb6ac168488e09808a",
            "3bebfd78b2e4766cd2339c0425dd76d1e306ecbaaf27c04580c140c9bb7b9a25",
        ),
    ];
    let mut actual = Vec::new();
    for (len, frames, ..) in cases {
        let samples = pcm(len);
        let dithered = frontend.process(&samples).unwrap();
        let silent = frontend
            .process_with_dither(&samples, &vec![0.0; len])
            .unwrap();
        for features in [&dithered, &silent] {
            assert_eq!(features.frames, frames, "{len}");
            assert_eq!(features.valid_frames, frames - 1, "{len}");
            assert_eq!(features.mel_bins, MEL_BINS, "{len}");
            assert_eq!(features.data.len(), frames * MEL_BINS, "{len}");
            // Positive zero, bit for bit.
            assert!(features.data[(frames - 1) * MEL_BINS..]
                .iter()
                .all(|x| x.to_bits() == 0));
            let mut mask = vec![1; frames - 1];
            mask.push(0);
            assert_eq!(features.attention_mask(), mask, "{len}");
        }
        actual.push((len, frames, hex(&dithered.data), hex(&silent.data)));
    }
    if PINNED {
        let expected: Vec<_> = cases
            .iter()
            .map(|&(len, frames, a, b)| (len, frames, a.to_owned(), b.to_owned()))
            .collect();
        assert_eq!(actual, expected);
    }
}

#[test]
fn dither_contract_is_locked() {
    // Raw Box-Muller outputs depend on system `libm` (`logf`/`sinf`/`cosf`/
    // `__sincosf_stret`), which can differ by 1 ULP across macOS SDKs (e.g.
    // macOS 15 CI vs macOS 27). Final feature bits after `1e-5` dither scaling
    // are bit-exact in `output_bits_frames_and_mask_are_locked`; here we lock
    // the portable dither invariants (length, finiteness, repeatability,
    // length-dependent seeding, and standard-normal moments).
    let n320 = dither(320);
    let n321 = dither(321);
    assert_ne!(
        &n320[..320],
        &n321[..320],
        "dither seed must depend on sample length"
    );
    dither(1_000);

    for len in [16_000, MAX_SAMPLES] {
        let noise = dither(len);
        let mean = noise.iter().map(|&v| f64::from(v)).sum::<f64>() / len as f64;
        let var = noise
            .iter()
            .map(|&v| {
                let d = f64::from(v) - mean;
                d * d
            })
            .sum::<f64>()
            / len as f64;
        assert!(mean.abs() < 0.05, "{len}: unexpected dither mean {mean}");
        assert!(
            (0.95..=1.05).contains(&var),
            "{len}: unexpected dither variance {var}"
        );
    }
}

/// Platform-independent dither contract: length, finite, repeatable.
fn dither(len: usize) -> Vec<f32> {
    let noise = deterministic_dither(len).unwrap();
    assert_eq!(noise.len(), len);
    assert!(noise.iter().all(|v| v.is_finite()), "{len}");
    let again = deterministic_dither(len).unwrap();
    assert_eq!(hex(&again), hex(&noise), "{len}");
    noise
}

#[test]
fn rejections_are_locked() {
    let frontend = frontend();
    for (len, error) in [
        (0, FrontendError::TooShort),
        (319, FrontendError::TooShort),
        (35 * 16_000 + 1, FrontendError::TooLong),
    ] {
        let samples = vec![0.0; len];
        assert_eq!(frontend.process(&samples).unwrap_err(), error);
        assert_eq!(
            frontend
                .process_with_dither(&samples, &samples)
                .unwrap_err(),
            error
        );
        assert_eq!(deterministic_dither(len).unwrap_err(), error);
    }
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut samples = pcm(1_000);
        samples[500] = bad;
        assert_eq!(
            frontend.process(&samples).unwrap_err(),
            FrontendError::NonFiniteInput
        );
        assert_eq!(
            frontend
                .process_with_dither(&samples, &[0.0; 1_000])
                .unwrap_err(),
            FrontendError::NonFiniteInput
        );
        assert_eq!(
            frontend
                .process_with_dither(&pcm(1_000), &samples)
                .unwrap_err(),
            FrontendError::InvalidDither
        );
    }
    assert_eq!(
        frontend
            .process_with_dither(&pcm(1_000), &[0.0; 999])
            .unwrap_err(),
        FrontendError::InvalidDither
    );

    let rejects = |window: &[f32], filters: &[f32]| {
        matches!(
            Frontend::new(window, filters),
            Err(FrontendError::InvalidCoefficients)
        )
    };
    let (window, filters) = (window(), filterbank());
    assert!(rejects(&window[1..], &filters));
    assert!(rejects(&window, &filters[1..]));
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut broken = window.clone();
        broken[0] = bad;
        assert!(rejects(&broken, &filters));
        let mut broken = filters.clone();
        broken[0] = bad;
        assert!(rejects(&window, &broken));
    }
    let mut negative = filters.clone();
    negative[0] = -1.0;
    assert!(rejects(&window, &negative));
}
