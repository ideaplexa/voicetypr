use super::*;

fn fixture() -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let window: Vec<f32> = (0..400)
        .map(|i| (200.0 - (i as f32 - 199.5).abs()) / 200.0)
        .collect();
    let filters: Vec<f32> = (0..128 * 257_usize)
        .map(|i| {
            let (mel, bin) = (i / 257, i % 257);
            let center = mel * 2 + 1;
            match bin.abs_diff(center) {
                0 => 1.0 / (mel as f32 + 1.0),
                1..=3 => 0.125 * (4 - bin.abs_diff(center)) as f32,
                _ => 0.0,
            }
        })
        .collect();
    let samples: Vec<f32> = (0..40_000)
        .map(|i| {
            let carrier = ((i * 37 + (i / 17) * 11) % 211) as f32 - 105.0;
            let envelope = (((i * 13) % 97) as f32 + 1.0) / 97.0;
            carrier / 128.0 * envelope
        })
        .collect();
    (window, filters, samples)
}

fn assert_bits(actual: &[f32], expected: &[f32], context: &str) {
    assert_eq!(actual.len(), expected.len(), "{context} length");
    for (index, (&actual, &expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            actual.to_bits(),
            expected.to_bits(),
            "{context} index {index}: actual {:08x}, expected {:08x}",
            actual.to_bits(),
            expected.to_bits()
        );
    }
}

fn assert_same_features(
    actual: &Features,
    expected: &super::scalar_reference::Features,
    mode: ReferenceMode,
) {
    assert_eq!(
        actual.raw_frames, expected.raw_frames,
        "{mode:?} raw frames"
    );
    assert_eq!(
        actual.normalization_frames, expected.normalization_frames,
        "{mode:?} normalization frames"
    );
    assert_eq!(
        actual.valid_frames, expected.valid_frames,
        "{mode:?} valid frames"
    );
    assert_eq!(
        actual.padded_frames, expected.padded_frames,
        "{mode:?} padded frames"
    );
    assert_bits(&actual.data, &expected.data, &format!("{mode:?}"));
}

#[test]
fn optimized_parallel_matches_scalar_reference_bits_for_all_modes() {
    let (window, filters, samples) = fixture();
    assert_eq!(samples.len() / 160 + 1, 251);
    for mode in [
        ReferenceMode::GgmlPinned,
        ReferenceMode::NemoMasked,
        ReferenceMode::Nemo240,
    ] {
        let config = Config::parakeet(mode);
        let actual = Frontend::new(config, &window, &filters)
            .unwrap()
            .process(&samples)
            .unwrap();
        let expected =
            super::scalar_reference::process(config, &window, &filters, &samples).unwrap();
        assert_same_features(&actual, &expected, mode);
    }
}

#[test]
fn frontend_parallel_iterators_run_inside_a_custom_rayon_pool() {
    let (window, filters, samples) = fixture();
    let config = Config::parakeet(ReferenceMode::GgmlPinned);
    let outside = Frontend::new(config, &window, &filters)
        .unwrap()
        .process(&samples)
        .unwrap();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    let inside = pool
        .install(|| {
            Frontend::new(config, &window, &filters)
                .unwrap()
                .process(&samples)
        })
        .unwrap();
    assert_bits(&inside.data, &outside.data, "custom rayon pool");
}

#[test]
fn parallel_path_propagates_nonfinite_output() {
    let (window, filters, _) = fixture();
    let config = Config::parakeet(ReferenceMode::GgmlPinned);
    let mut frontend = Frontend::new(config, &window, &filters).unwrap();
    assert_eq!(
        frontend.process(&[f32::MAX; 5_120]).unwrap_err(),
        Error::NonFiniteOutput
    );
}

#[test]
fn preemphasis_scratch_survives_short_long_short_and_matches_fresh_bits() {
    let (window, filters, samples) = fixture();
    let config = Config::parakeet(ReferenceMode::GgmlPinned);
    let short = &samples[..320];
    let mut reused = Frontend::new(config, &window, &filters).unwrap();

    let first_short = reused.process(short).unwrap();
    let fresh_first = Frontend::new(config, &window, &filters)
        .unwrap()
        .process(short)
        .unwrap();
    assert_bits(&first_short.data, &fresh_first.data, "first short reuse");

    let long = reused.process(&samples).unwrap();
    let fresh_long = Frontend::new(config, &window, &filters)
        .unwrap()
        .process(&samples)
        .unwrap();
    assert_bits(&long.data, &fresh_long.data, "long reuse");
    let pointer = reused.preemphasized.as_ptr();
    let capacity = reused.preemphasized.capacity();
    assert!(capacity >= samples.len());

    let second_short = reused.process(short).unwrap();
    assert_eq!(reused.preemphasized.as_ptr(), pointer);
    assert_eq!(reused.preemphasized.capacity(), capacity);
    assert_bits(&second_short.data, &first_short.data, "second short reuse");
}
