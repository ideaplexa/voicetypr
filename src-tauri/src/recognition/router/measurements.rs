use super::types::{Gpu, Machine, Reason};

pub(super) const FLEURS: &str = "VOIC-25 FLEURS, 3 Dec 2026";
pub(super) const FLEURS_EN_V2: &str = "VOIC-25 FLEURS English with Parakeet V2, 7 Dec 2026";
/// VOIC-33 on an M4 Pro, Parakeet Ultra in Core ML int8 (FluidInference
/// parakeet-ultra-coreml at 95eaa59a), on the same 25 FLEURS clips per
/// language as the rows above, paired bootstrap. Ultra decodes a 10.6 s clip
/// in 58 ms (median) against Turbo's 0.99 s for a 15 s take, so where the two
/// are as accurate Ultra is the faster.
pub(super) const FLEURS_ULTRA: &str = "VOIC-33 FLEURS with Parakeet Ultra, 8 Dec 2026";
/// VOIC-25 on the Mac, 9 Dec: Parakeet Ultra and V3 through one sidecar build
/// of this release over the 100 FLEURS clips per language behind the FLEURS
/// rows, paired against those rows' Turbo.
pub(super) const FLEURS_100_ULTRA: &str = "VOIC-25 FLEURS with Parakeet Ultra, 9 Dec 2026";
pub(super) const ULTRA: &str = "parakeet-ultra";
pub(super) const V3: &str = "parakeet-tdt-0.6b-v3";
pub(super) const V2: &str = "parakeet-tdt-0.6b-v2";
pub(super) const TURBO: &str = "large-v3-turbo";
pub(super) const LARGE_V3: &str = "large-v3";
/// Ryzen 7 5825U with a Radeon iGPU. Accuracy: 25 FLEURS clips per language,
/// 7 Dec. Speed: the optimised whisper.cpp build (MOI-1322), 8 Dec.
pub(super) const WINDOWS_LAPTOP: &str =
    "VOIC-25 Windows laptop FLEURS, accuracy 7 Dec 2026, speed 8 Dec 2026 (MOI-1322 build)";

/// Windows x64 with Parakeet on the CPU and a proven GPU: per language, the
/// measured order. Turbo on the GPU is more accurate in each language (paired
/// bootstrap, at least 96%); Parakeet V3 on the CPU takes 0.11x the audio's
/// length against Turbo's 0.69x (median, 0.43 to 1.07x). The long-take rule
/// keeps Parakeet V3 first.
pub(super) const WINDOWS_GPU_MEASURED: &[(&str, &[&str], Reason, &str)] = &[
    // WER %, Turbo on the GPU / Parakeet V3 on the CPU.
    ("en", &[TURBO, V3], Reason::MostAccurate, WINDOWS_LAPTOP), // 5.1 / 10.8
    ("de", &[TURBO, V3], Reason::MostAccurate, WINDOWS_LAPTOP), // 5.5 / 8.2
    ("es", &[TURBO, V3], Reason::MostAccurate, WINDOWS_LAPTOP), // 3.7 / 5.3
    ("pl", &[TURBO, V3], Reason::MostAccurate, WINDOWS_LAPTOP), // 5.3 / 11.6
];

/// Whisper models slower than real time when they run on the CPU on Windows:
/// Turbo takes 2.15x the audio's length on an 8-core Zen 3 with the optimised
/// build, and Large v3 runs Turbo's encoder with a larger decoder. Base
/// (English) keeps up there, at 0.14 to 0.16x.
pub(super) fn too_slow(machine: Machine, engine: &str, model: &str) -> bool {
    matches!(machine, Machine::WindowsX64 { gpu: Gpu::None, .. })
        && engine == "whisper"
        && matches!(model, TURBO | LARGE_V3)
}

/// Apple Silicon: per language, the measured order and why the first wins.
/// Turbo and Parakeet V3 are within the 1.5 s stop-to-text limit; Large v3 is not.
pub(super) const APPLE_SILICON_MEASURED: &[(&str, &[&str], Reason, &str)] = &[
    // Ultra sits directly ahead of V3 in en, nl and pl: VOIC-40, 10 Dec, Ultra vs V3 in one
    // ONNX export recipe with `<unk>` removed, on unseen FLEURS test speech and the
    // VoxPopuli test set, paired bootstrap per language. Turbo and V2 keep their places.
    // en, Ultra / V3 WER %: FLEURS 4.95 / 5.60 (CI -0.90 to -0.42), VoxPopuli 6.05 / 6.70
    // (-0.85 to -0.47).
    (
        "en",
        &[V2, TURBO, ULTRA, V3],
        Reason::AsAccurateAndFaster,
        FLEURS_EN_V2,
    ),
    // WER % Ultra / Turbo / V3: 3.8 / 3.4 / 9.8. No clear difference from Turbo
    // (Ultra lower in 16% of resamples, not Turbo lower in 95%); beats V3 (99.7%).
    (
        "es",
        &[ULTRA, TURBO, V3],
        Reason::AsAccurateAndFaster,
        FLEURS_ULTRA,
    ),
    // VOIC-25, 9 Dec, 100 FLEURS clips: Turbo 4.8 is ahead of Ultra 5.9 (97%).
    // nl, Ultra / V3: FLEURS 6.88 / 7.66 (CI -1.17 to -0.37), VoxPopuli 11.05 / 12.04
    // (-1.25 to -0.74).
    ("nl", &[TURBO, ULTRA, V3], Reason::MostAccurate, FLEURS),
    // pl, Ultra / V3: FLEURS 6.25 / 7.20 (CI -1.27 to -0.63), VoxPopuli 6.54 / 7.64
    // (-1.37 to -0.85).
    ("pl", &[TURBO, ULTRA, V3], Reason::MostAccurate, FLEURS),
    // 4.8 / 5.2 / 7.1. Ultra ties Turbo and beats V3 (99.6%).
    (
        "de",
        &[ULTRA, V3, TURBO],
        Reason::AsAccurateAndFaster,
        FLEURS_ULTRA,
    ),
    // 4.2 / 4.7 / 5.2. Beats V3 (99.8%); Ultra lower than Turbo in 85%.
    (
        "fr",
        &[ULTRA, V3, TURBO],
        Reason::AsAccurateAndFaster,
        FLEURS_100_ULTRA,
    ),
    // 2.2 / 2.4 / 2.8. Beats V3 (99.8%); Ultra lower than Turbo in 70%.
    (
        "it",
        &[ULTRA, V3, TURBO],
        Reason::AsAccurateAndFaster,
        FLEURS_100_ULTRA,
    ),
    // 2.8 / 3.4 / 3.6. Beats V3 (99.2%); Ultra lower than Turbo in 94.6%.
    (
        "pt",
        &[ULTRA, V3, TURBO],
        Reason::AsAccurateAndFaster,
        FLEURS_100_ULTRA,
    ),
];

/// The Whisper catalog's ranking fields (whisper/manager.rs), checked by a test:
/// (name, recommended, speed_score, accuracy_score, size).
pub(super) const WHISPER: &[(&str, bool, u8, u8, u64)] = &[
    ("base.en", false, 8, 5, 147_964_211),
    (LARGE_V3, true, 2, 9, 3_095_033_483),
    (TURBO, true, 7, 9, 1_624_555_275),
    ("small.en", false, 7, 6, 487_614_201),
];

/// Cloud providers in the order they are offered; Deepgram is measured below
/// every local Whisper (VOIC-25 FLEURS), so it comes last.
pub(super) const CLOUD: &[&str] = &[
    "soniox",
    "openai",
    "groq",
    "cohere",
    "gemini",
    "muse",
    "assemblyai",
    "deepgram",
];

/// Engines known to drop whole stretches of dictations over 30 s (VOIC-25,
/// med-dictate, surprise 7). One is never chosen over an engine without that
/// loss until the gap guard is proven on real long takes or the router can see
/// the take's length.
pub(super) const LONG_TAKE_LOSS: &[&str] = &["whisper"];
pub(super) const LONG_TAKES: &str = "VOIC-25 med-dictate long dictations";
