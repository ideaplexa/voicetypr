use super::*;

fn tiny(mode: ReferenceMode) -> Config {
    Config {
        mode,
        fft_size: 4,
        window_size: 2,
        hop_size: 1,
        mel_bins: 3,
        preemphasis: 0.0,
        log_epsilon: 1.0,
        normalization_epsilon: 1e-5,
        pad_to_multiple: 1,
        pad_value: 0.0,
    }
}

fn identity_filters() -> [f32; 9] {
    [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "actual={actual}, expected={expected}, tolerance={tolerance}"
    );
}

fn dft(input: &[(f64, f64)]) -> Vec<(f64, f64)> {
    (0..input.len())
        .map(|k| {
            input.iter().enumerate().fold((0.0, 0.0), |sum, (n, x)| {
                let angle = -std::f64::consts::TAU * (k * n) as f64 / input.len() as f64;
                (
                    sum.0 + x.0 * angle.cos() - x.1 * angle.sin(),
                    sum.1 + x.0 * angle.sin() + x.1 * angle.cos(),
                )
            })
        })
        .collect()
}

#[test]
fn radix_two_matches_independent_complex_dft_through_512() {
    for size in [2, 4, 8, 16, 32, 64, 128, 256, 512] {
        let mut values: Vec<Complex> = (0..size)
            .map(|i| Complex {
                re: ((i * 19 % 31) as f32 - 15.0) / 16.0,
                im: ((i * 7 % 13) as f32 - 6.0) / 8.0,
            })
            .collect();
        let expected = dft(&values
            .iter()
            .map(|x| (f64::from(x.re), f64::from(x.im)))
            .collect::<Vec<_>>());
        FftPlan::new(size).unwrap().transform(&mut values);
        for (actual, expected) in values.iter().zip(expected) {
            close(f64::from(actual.re), expected.0, 3e-4);
            close(f64::from(actual.im), expected.1, 3e-4);
        }
    }
}

#[test]
fn real_fft_dc_nyquist_and_impulse_are_unscaled() {
    let plan = FftPlan::new(8).unwrap();
    for (input, expected) in [
        ([1.0; 8], [8.0, 0.0, 0.0, 0.0, 0.0]),
        (
            [1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0],
            [0.0, 0.0, 0.0, 0.0, 8.0],
        ),
        ([1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], [1.0; 5]),
    ] {
        let mut values = input.map(|re| Complex { re, im: 0.0 });
        plan.transform(&mut values);
        for (bin, expected) in values.iter().zip(expected) {
            close(f64::from(bin.re), expected, 1e-6);
            close(f64::from(bin.im), 0.0, 1e-6);
        }
    }
}

#[test]
fn centered_zero_padding_matches_hand_calculated_stft() {
    let mut frontend = Frontend::new(
        tiny(ReferenceMode::GgmlPinned),
        &[1.0, 1.0],
        &identity_filters(),
    )
    .unwrap();
    for (frame, expected) in [
        [1.0, 1.0, 1.0],
        [9.0, 5.0, 1.0],
        [25.0, 13.0, 1.0],
        [49.0, 25.0, 1.0],
        [16.0, 16.0, 16.0],
    ]
    .iter()
    .enumerate()
    {
        frontend.frame_power(&[1.0, 2.0, 3.0, 4.0], frame);
        for (actual, expected) in frontend.power.iter().zip(expected) {
            close(f64::from(*actual), *expected, 1e-6);
        }
    }
}

#[test]
fn preemphasis_precedes_padding_and_keeps_first_sample() {
    let mut config = tiny(ReferenceMode::GgmlPinned);
    config.preemphasis = 0.5;
    let mut frontend = Frontend::new(config, &[1.0, 1.0], &identity_filters()).unwrap();
    frontend.frame_power(&[2.0, 3.0, 5.0, 7.0], 0);
    assert_eq!(frontend.power, [4.0; 3]);
    frontend.frame_power(&[2.0, 3.0, 5.0, 7.0], 1);
    assert_eq!(frontend.power, [16.0, 8.0, 0.0]);
    frontend.frame_power(&[2.0, 3.0, 5.0, 7.0], 4);
    assert_eq!(frontend.power, [20.25; 3]);
}

#[test]
fn normalization_uses_sample_variance_and_epsilon_outside_sqrt() {
    let mut config = tiny(ReferenceMode::GgmlPinned);
    config.mel_bins = 1;
    config.normalization_epsilon = 0.5;
    let mut values = [1.0, 2.0, 3.0];
    normalize(&mut values, config, 2).unwrap();
    let denominator = 0.5_f64.sqrt() + 0.5;
    for (actual, numerator) in values.iter().zip([-0.5, 0.5, 1.5]) {
        close(f64::from(*actual), numerator / denominator, 1e-7);
    }
}

#[test]
fn hand_calculated_log_mel_is_frame_major_with_extra_frame_normalized() {
    let config = tiny(ReferenceMode::GgmlPinned);
    let mut frontend = Frontend::new(config, &[1.0, 1.0], &identity_filters()).unwrap();
    let result = frontend.process(&[1.0, 2.0, 3.0, 4.0]).unwrap();
    let energies = [
        [1.0_f64, 1.0, 1.0],
        [9.0, 5.0, 1.0],
        [25.0, 13.0, 1.0],
        [49.0, 25.0, 1.0],
        [16.0, 16.0, 16.0],
    ];
    for mel in 0..3 {
        let logs: Vec<f64> = energies
            .iter()
            .map(|x| f64::from((x[mel] + 1.0).ln() as f32))
            .collect();
        let mean = logs[..4].iter().sum::<f64>() / 4.0;
        let std = (logs[..4].iter().map(|x| (x - mean).powi(2)).sum::<f64>() / 3.0).sqrt();
        for (frame, log) in logs.iter().enumerate() {
            close(
                f64::from(result.data[frame * 3 + mel]),
                (log - mean) / (std + f64::from(config.normalization_epsilon)),
                0.02,
            );
        }
    }
    assert_eq!(result.normalization_frames, 4);
    assert_eq!(result.raw_frames, 5);
    assert_eq!(result.valid_frames, 5);
    assert_eq!(result.padded_frames, 5);
}

#[test]
fn nonzero_filter_spans_match_dense_filterbank_bits() {
    let config = Config::parakeet(ReferenceMode::GgmlPinned);
    let window: Vec<f32> = (0..400)
        .map(|i| ((i * 7 % 13) as f32 + 1.0) / 14.0)
        .collect();
    let filters: Vec<f32> = (0..128 * 257_usize)
        .map(|i| {
            let (mel, bin) = (i / 257, i % 257);
            let center = mel * 2 + 1;
            match (mel, bin.abs_diff(center)) {
                (5, _) => 0.0,
                (_, 0) => 1.0 / (mel as f32 + 1.0),
                (_, 1..=3) => 0.125 * (4 - bin.abs_diff(center)) as f32,
                _ => 0.0,
            }
        })
        .collect();
    let samples: Vec<f32> = (0..3_201)
        .map(|i| ((i * 37 % 211) as f32 - 105.0) / 128.0)
        .collect();
    let mut sparse = Frontend::new(config, &window, &filters).unwrap();
    let mut dense = Frontend::new(config, &window, &filters).unwrap();
    assert_eq!(sparse.filter_spans[5], (0, 0));
    assert!(sparse.filter_spans.iter().skip(6).all(|&(a, b)| b - a <= 7));
    dense.filter_spans.fill((0, 257));
    let sparse = sparse.process(&samples).unwrap();
    let dense = dense.process(&samples).unwrap();
    assert!(sparse
        .data
        .iter()
        .map(|x| x.to_bits())
        .eq(dense.data.iter().map(|x| x.to_bits())));
}

#[test]
fn independent_direct_dft_frontend_fixture_with_default_dimensions() {
    let config = Config::parakeet(ReferenceMode::GgmlPinned);
    let window: Vec<f32> = (0..400)
        .map(|i| (200.0 - (i as f32 - 199.5).abs()) / 200.0)
        .collect();
    let filters: Vec<f32> = (0..128 * 257)
        .map(|i| {
            if i % 257 == (i / 257 * 2 + 1) {
                0.25
            } else {
                0.0
            }
        })
        .collect();
    let samples: Vec<f32> = (0..701)
        .map(|i| ((i * 43 % 127) as f32 - 63.0) / 64.0)
        .collect();
    let mut frontend = Frontend::new(config, &window, &filters).unwrap();
    let actual = frontend.process(&samples).unwrap();
    let mut expected = vec![0.0_f64; actual.raw_frames * 128];
    for frame in 0..actual.raw_frames {
        let input: Vec<(f64, f64)> = (0..512)
            .map(|k| {
                let source = (frame * 160 + k) as isize - 256;
                if !(56..456).contains(&k) || source < 0 || source >= samples.len() as isize {
                    return (0.0, 0.0);
                }
                let source = source as usize;
                let previous = if source == 0 {
                    0.0
                } else {
                    samples[source - 1]
                };
                (
                    f64::from((samples[source] - config.preemphasis * previous) * window[k - 56]),
                    0.0,
                )
            })
            .collect();
        let spectrum = dft(&input);
        for mel in 0..128 {
            let bin = spectrum[mel * 2 + 1];
            expected[frame * 128 + mel] = f64::from(
                ((bin.0 * bin.0 + bin.1 * bin.1) * 0.25 + f64::from(config.log_epsilon)).ln()
                    as f32,
            );
        }
    }
    for mel in 0..128 {
        let mean = (0..4).map(|frame| expected[frame * 128 + mel]).sum::<f64>() / 4.0;
        let std = ((0..4)
            .map(|frame| (expected[frame * 128 + mel] - mean).powi(2))
            .sum::<f64>()
            / 3.0)
            .sqrt();
        for frame in 0..5 {
            let normalized = (expected[frame * 128 + mel] - mean)
                / (std + f64::from(config.normalization_epsilon));
            close(f64::from(actual.data[frame * 128 + mel]), normalized, 2e-3);
        }
    }
}

#[test]
fn nemo_masks_extra_frame_and_pads_after_normalization() {
    let mut config = tiny(ReferenceMode::NemoMasked);
    config.pad_to_multiple = 4;
    config.pad_value = -7.0;
    let result = Frontend::new(config, &[1.0, 1.0], &identity_filters())
        .unwrap()
        .process(&[1.0, 2.0, 3.0, 4.0])
        .unwrap();
    let ggml = Frontend::new(
        tiny(ReferenceMode::GgmlPinned),
        &[1.0, 1.0],
        &identity_filters(),
    )
    .unwrap()
    .process(&[1.0, 2.0, 3.0, 4.0])
    .unwrap();
    assert_eq!(&result.data[..12], &ggml.data[..12]);
    assert_eq!(&result.data[12..], &[-7.0; 12]);
    assert_eq!(
        (result.raw_frames, result.valid_frames, result.padded_frames),
        (5, 4, 8)
    );
}

#[test]
fn nemo240_reflects_preemphasized_signal_without_repeating_edge() {
    let mut config = tiny(ReferenceMode::Nemo240);
    config.window_size = 4;
    let mut frontend = Frontend::new(config, &[1.0; 4], &identity_filters()).unwrap();
    frontend.frame_power(&[1.0, 2.0, 3.0, 4.0], 0);
    assert_eq!(frontend.power, [64.0, 4.0, 0.0]);
    frontend.frame_power(&[1.0, 2.0, 3.0, 4.0], 4);
    assert_eq!(frontend.power, [144.0, 4.0, 0.0]);
    config.preemphasis = 0.5;
    let mut frontend = Frontend::new(config, &[1.0; 4], &identity_filters()).unwrap();
    frontend.frame_power(&[1.0, 2.0, 3.0, 4.0], 0);
    assert_eq!(frontend.power, [36.0, 1.0, 0.0]);
    frontend.frame_power(&[1.0, 2.0, 3.0, 4.0], 4);
    assert_eq!(frontend.power, [64.0, 1.0, 0.0]);
}

#[test]
fn nemo240_normalizes_all_raw_frames_then_pads() {
    let config = Config {
        pad_to_multiple: 4,
        pad_value: -7.0,
        ..tiny(ReferenceMode::Nemo240)
    };
    let result = Frontend::new(config, &[1.0; 2], &identity_filters())
        .unwrap()
        .process(&[1.0, 2.0, 3.0, 4.0])
        .unwrap();
    let energies = [
        [9.0_f64, 5.0, 1.0],
        [9.0, 5.0, 1.0],
        [25.0, 13.0, 1.0],
        [49.0, 25.0, 1.0],
        [49.0, 25.0, 1.0],
    ];
    for mel in 0..3 {
        let logs = energies.map(|row| f64::from((row[mel] + 1.0).ln() as f32));
        let mean = logs.iter().sum::<f64>() / 5.0;
        let std = (logs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / 4.0).sqrt();
        for (frame, value) in logs.iter().enumerate() {
            close(
                f64::from(result.data[frame * 3 + mel]),
                (value - mean) / (std + f64::from(config.normalization_epsilon)),
                1e-6,
            );
        }
    }
    assert_eq!(result.raw_frames, 5);
    assert_eq!(result.normalization_frames, 5);
    assert_eq!(result.valid_frames, 5);
    assert_eq!(result.padded_frames, 8);
    assert_eq!(&result.data[15..], &[-7.0; 9]);
}

#[test]
fn nemo240_short_reflect_and_normalization_bounds_are_explicit() {
    let config = Config::parakeet(ReferenceMode::Nemo240);
    let mut frontend = Frontend::new(config, &[1.0; 400], &vec![0.0; 128 * 257]).unwrap();
    assert_eq!(frontend.process(&[]).unwrap_err(), Error::EmptyInput);
    for length in [1, 159, 160, 255, 256] {
        assert_eq!(
            frontend.process(&vec![0.0; length]).unwrap_err(),
            Error::ReflectPaddingTooShort
        );
    }
    for length in [257, 319, 320] {
        let result = frontend.process(&vec![0.0; length]).unwrap();
        assert_eq!(result.raw_frames, length / 160 + 1);
        assert_eq!(result.normalization_frames, result.raw_frames);
        assert_eq!(result.valid_frames, result.raw_frames);
        assert!(result.data.iter().all(|x| *x == 0.0));
    }
    let config = Config {
        hop_size: 512,
        ..config
    };
    let mut frontend = Frontend::new(config, &[1.0; 400], &vec![0.0; 128 * 257]).unwrap();
    assert_eq!(frontend.process(&[0.0; 257]).unwrap_err(), Error::TooShort);
}

#[test]
fn nemo240_sample_20480_boundary_counts_every_reflected_frame() {
    let config = Config::parakeet(ReferenceMode::Nemo240);
    let mut frontend = Frontend::new(config, &[1.0; 400], &vec![0.0; 128 * 257]).unwrap();
    for (length, expected_frames, expected_subsampled) in
        [(20479, 128, 16), (20480, 129, 17), (20481, 129, 17)]
    {
        let result = frontend.process(&vec![0.0; length]).unwrap();
        assert_eq!(result.raw_frames, expected_frames);
        assert_eq!(result.normalization_frames, expected_frames);
        assert_eq!(result.valid_frames, expected_frames);
        assert_eq!(result.valid_frames.div_ceil(8), expected_subsampled);
    }
}

#[test]
fn sample_20480_boundary_exposes_extra_subsampled_frame_only_in_ggml() {
    for mode in [ReferenceMode::GgmlPinned, ReferenceMode::NemoMasked] {
        let config = Config::parakeet(mode);
        let mut frontend = Frontend::new(config, &[1.0; 400], &vec![0.0; 128 * 257]).unwrap();
        for length in [20479, 20480, 20481] {
            let result = frontend.process(&vec![0.0; length]).unwrap();
            assert_eq!(result.normalization_frames, length / 160);
            assert_eq!(result.raw_frames, length / 160 + 1);
            let expected = if mode == ReferenceMode::GgmlPinned && length >= 20480 {
                17
            } else {
                16
            };
            assert_eq!(result.valid_frames.div_ceil(8), expected);
        }
    }
}

#[test]
fn silence_and_zero_energy_channels_are_finite_zero() {
    for mode in [ReferenceMode::GgmlPinned, ReferenceMode::NemoMasked] {
        let config = tiny(mode);
        for (samples, filters) in [
            ([0.0; 4], identity_filters()),
            ([1.0, -2.0, 3.0, -4.0], [0.0; 9]),
        ] {
            let result = Frontend::new(config, &[1.0, 1.0], &filters)
                .unwrap()
                .process(&samples)
                .unwrap();
            assert!(result.data.iter().all(|x| *x == 0.0));
        }
    }
}

#[test]
fn rejects_empty_short_nonfinite_and_overflowing_signal() {
    let mut frontend = Frontend::new(
        Config::parakeet(ReferenceMode::GgmlPinned),
        &[1.0; 400],
        &vec![1.0; 128 * 257],
    )
    .unwrap();
    assert_eq!(frontend.process(&[]).unwrap_err(), Error::EmptyInput);
    for length in [1, 159, 160, 255, 319] {
        assert_eq!(
            frontend.process(&vec![0.0; length]).unwrap_err(),
            Error::TooShort
        );
    }
    assert!(frontend.process(&[0.0; 320]).is_ok());
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(
            frontend.process(&[value; 320]).unwrap_err(),
            Error::NonFiniteInput
        );
    }
    assert_eq!(
        frontend.process(&[f32::MAX; 320]).unwrap_err(),
        Error::NonFiniteOutput
    );
}

#[test]
fn rejects_invalid_configuration_and_supplied_coefficients() {
    let good = tiny(ReferenceMode::GgmlPinned);
    for config in [
        Config {
            fft_size: 3,
            ..good
        },
        Config {
            fft_size: 1,
            ..good
        },
        Config {
            window_size: 0,
            ..good
        },
        Config {
            window_size: 5,
            ..good
        },
        Config {
            hop_size: 0,
            ..good
        },
        Config {
            mel_bins: 0,
            ..good
        },
        Config {
            preemphasis: f32::NAN,
            ..good
        },
        Config {
            log_epsilon: 0.0,
            ..good
        },
        Config {
            normalization_epsilon: -1.0,
            ..good
        },
        Config {
            normalization_epsilon: f32::INFINITY,
            ..good
        },
        Config {
            pad_to_multiple: 0,
            ..good
        },
        Config {
            pad_to_multiple: 4,
            ..good
        },
        Config {
            pad_value: 1.0,
            ..good
        },
    ] {
        assert!(matches!(
            Frontend::new(config, &[1.0; 2], &identity_filters()),
            Err(Error::InvalidConfig)
        ));
    }
    for window in [&[1.0][..], &[1.0, f32::NAN], &[1.0, f32::INFINITY]] {
        assert!(matches!(
            Frontend::new(good, window, &identity_filters()),
            Err(Error::InvalidWindow)
        ));
    }
    assert!(matches!(
        Frontend::new(good, &[1.0; 2], &[1.0; 8]),
        Err(Error::InvalidFilterbank)
    ));
    for value in [-1.0, f32::NAN, f32::INFINITY] {
        let mut filters = identity_filters();
        filters[1] = value;
        assert!(matches!(
            Frontend::new(good, &[1.0; 2], &filters),
            Err(Error::InvalidFilterbank)
        ));
    }
    assert!(matches!(
        Frontend::new(
            Config {
                mel_bins: usize::MAX,
                ..good
            },
            &[1.0; 2],
            &[]
        ),
        Err(Error::SizeOverflow)
    ));
}

#[test]
fn rejects_padding_size_overflow() {
    let config = Config {
        pad_to_multiple: usize::MAX,
        ..tiny(ReferenceMode::NemoMasked)
    };
    let mut frontend = Frontend::new(config, &[1.0; 2], &identity_filters()).unwrap();
    assert_eq!(
        frontend.process(&[1.0; 4]).unwrap_err(),
        Error::SizeOverflow
    );
}

#[test]
fn plan_and_frame_scratch_are_reused_across_calls() {
    let mut frontend = Frontend::new(
        tiny(ReferenceMode::GgmlPinned),
        &[1.0; 2],
        &identity_filters(),
    )
    .unwrap();
    let pointers = (
        frontend.spectrum.as_ptr(),
        frontend.power.as_ptr(),
        frontend.fft.stage_roots.as_ptr(),
        frontend.fft.reverse.as_ptr(),
    );
    let first = frontend.process(&[1.0, 2.0, 3.0, 4.0]).unwrap();
    frontend.process(&[-4.0, 3.0, -2.0, 1.0, 0.5]).unwrap();
    let third = frontend.process(&[1.0, 2.0, 3.0, 4.0]).unwrap();
    assert_eq!(first.data, third.data);
    assert_eq!(
        pointers,
        (
            frontend.spectrum.as_ptr(),
            frontend.power.as_ptr(),
            frontend.fft.stage_roots.as_ptr(),
            frontend.fft.reverse.as_ptr()
        )
    );
}
