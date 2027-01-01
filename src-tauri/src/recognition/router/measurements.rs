use super::types::{Gpu, Machine, Reason};

pub(super) const FLEURS: &str = "VOIC-25 FLEURS, 3 Dec 2026";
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
/// 8-model Apple Silicon bake-off, 27 Dec 2026: LibriSpeech RC single,
/// back-to-back and 69.6 s long takes plus 100 local real-speech clips.
/// Ultra is #1 unbiased real-speech WER (10.38% all / 11.67% edited) and
/// 162 ms p50; Nano 8-bit is #2 (10.52% / 12.58%, 335 ms); V3 is 10.86% /
/// 12.52%; Turbo is 13.32% / 13.42%; Nemotron is 17.65% / 19.48%. V2 has
/// LibriSpeech RC WER 0.00% short / 0.50% long and 160 ms real-speech p50;
/// its real-speech WER is omitted because of V2 construction bias.
/// The run was English only: no other language may cite it.
pub(super) const APPLE_SILICON_BAKE_OFF: &str =
    "Apple Silicon 8-model bake-off, 27 Dec 2026 (LibriSpeech RC + 100 real-speech clips)";
pub(super) const ULTRA: &str = "parakeet-ultra";
pub(super) const V3: &str = "parakeet-tdt-0.6b-v3";
pub(super) const V2: &str = "parakeet-tdt-0.6b-v2";
pub(super) const COHERE_2B: &str = "cohere-transcribe-2-8bit";
/// M4 Pro, known language, verbatim. 120 held-out FLEURS clips, 15 per
/// language. The three-way comparison covers 105 (excludes English):
/// 2B 8-bit 4.11%, Nano 8-bit 5.31%, Turbo beam 6.62% (Japanese uses CER).
/// English 2B vs Nano: 3.77% vs 5.35%. Keep the English bake-off leader.
pub(super) const COHERE_HELD_OUT: &str =
    "Apple Silicon held-out FLEURS, 120 clips (105 paired with Whisper Turbo)";
pub(super) const NANO_8BIT: &str = "cohere-transcribe-2-nano-8bit";
pub(super) const TURBO: &str = "large-v3-turbo";
pub(super) const LARGE_V3: &str = "large-v3";
/// Ryzen 7 5825U with a Radeon iGPU. Accuracy: 25 FLEURS clips per language,
/// 7 Dec. Speed: the optimised whisper.cpp build (MOI-1322), 8 Dec.
pub(super) const WINDOWS_LAPTOP: &str =
    "VOIC-25 Windows laptop FLEURS, accuracy 7 Dec 2026, speed 8 Dec 2026 (MOI-1322 build)";
/// The two sources behind a row that ranks Turbo, Ultra and V3: the laptop
/// measured Turbo against V3 only, and VOIC-40 measured Ultra against V3 only,
/// in one ONNX export recipe on unseen FLEURS and VoxPopuli (en, nl, pl).
pub(super) const WINDOWS_LAPTOP_AND_VOIC_40: &str =
    "VOIC-25 Windows laptop FLEURS (Turbo vs V3), 7/8 Dec 2026; VOIC-40 ONNX export (Ultra vs V3), 10 Dec 2026";

/// Windows x64 with Parakeet on the CPU and a proven GPU: per language, the
/// measured order. Turbo on the GPU is more accurate in each language (paired
/// bootstrap, at least 96%); Parakeet on the CPU takes 0.11x the audio's
/// length against Turbo's 0.69x (median, 0.43 to 1.07x). Ultra sits ahead of
/// V3 only in en and pl, where VOIC-40 measured it lower; Ultra is unmeasured
/// on Windows in de and es, so V3 stays first there. The long-take rule keeps
/// the first Parakeet of each row ahead of Turbo.
pub(super) const WINDOWS_GPU_MEASURED: &[(&str, &[&str], Reason, &str)] = &[
    // WER %, Turbo on the GPU / Parakeet V3 on the CPU.
    // en, Ultra / V3 (VOIC-40): FLEURS 4.95 / 5.60, VoxPopuli 6.05 / 6.70.
    (
        "en",
        &[TURBO, ULTRA, V3],
        Reason::MostAccurate,
        WINDOWS_LAPTOP_AND_VOIC_40,
    ), // 5.1 / 10.8
    ("de", &[TURBO, V3], Reason::MostAccurate, WINDOWS_LAPTOP), // 5.5 / 8.2
    ("es", &[TURBO, V3], Reason::MostAccurate, WINDOWS_LAPTOP), // 3.7 / 5.3
    // pl, Ultra / V3 (VOIC-40): FLEURS 6.25 / 7.20, VoxPopuli 6.54 / 7.64.
    (
        "pl",
        &[TURBO, ULTRA, V3],
        Reason::MostAccurate,
        WINDOWS_LAPTOP_AND_VOIC_40,
    ), // 5.3 / 11.6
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
/// Ultra, Nano 8-bit, Turbo and Parakeet V3 are within the 1.5 s stop-to-text
/// limit; Large v3 is not.
pub(super) const APPLE_SILICON_MEASURED: &[(&str, &[&str], Reason, &str)] = &[
    // Ultra is #1 unbiased real-speech WER in the 8-model bake-off (10.38% all /
    // 11.67% edited) at 162 ms p50 against V2's 160 ms, and covers 25 languages
    // to V2's one. V2 stays the English-only fallback; Nano 8-bit is #2
    // (10.52% / 12.58%). VOIC-40 also measured Ultra ahead of V3 on unseen
    // FLEURS and VoxPopuli (en FLEURS 4.95 / 5.60, VoxPopuli 6.05 / 6.70).
    (
        "en",
        &[ULTRA, V2, COHERE_2B, NANO_8BIT, TURBO, V3],
        Reason::AsAccurateAndFaster,
        APPLE_SILICON_BAKE_OFF,
    ),
    // WER % Ultra / Turbo / V3: 3.8 / 3.4 / 9.8. No clear difference from Turbo
    // (Ultra lower in 16% of resamples, not Turbo lower in 95%); beats V3 (99.7%).
    (
        "es",
        &[ULTRA, COHERE_2B, NANO_8BIT, TURBO, V3],
        Reason::AsAccurateAndFaster,
        FLEURS_ULTRA,
    ),
    // VOIC-25, 9 Dec, 100 FLEURS clips: Turbo 4.8 is ahead of Ultra 5.9 (97%).
    // nl, Ultra / V3: FLEURS 6.88 / 7.66 (CI -1.17 to -0.37), VoxPopuli 11.05 / 12.04
    // (-1.25 to -0.74).
    ("nl", &[TURBO, ULTRA, V3], Reason::MostAccurate, FLEURS),
    // pl, Ultra / V3: FLEURS 6.25 / 7.20 (CI -1.27 to -0.63), VoxPopuli 6.54 / 7.64
    // (-1.37 to -0.85).
    // No paired Ultra vs Cohere measurement. The long-take rule keeps Ultra first.
    ("pl", &[TURBO, ULTRA, V3], Reason::MostAccurate, FLEURS),
    // 4.8 / 5.2 / 7.1. Ultra ties Turbo and beats V3 (99.6%).
    (
        "de",
        &[ULTRA, COHERE_2B, NANO_8BIT, V3, TURBO],
        Reason::AsAccurateAndFaster,
        FLEURS_ULTRA,
    ),
    // Ultra does not cover these four languages. Held-out FLEURS, 15 clips
    // each, 2B 8-bit / Nano 8-bit / Turbo beam (WER %, Japanese CER %):
    // ar 12.58 / 14.19 / 17.42       ja 1.97 / 2.76 / 3.29
    // ko  8.74 /  9.22 / 11.17       vi 4.09 / 6.25 / 10.34
    (
        "ar",
        &[COHERE_2B, NANO_8BIT, TURBO],
        Reason::MostAccurate,
        COHERE_HELD_OUT,
    ),
    (
        "ja",
        &[COHERE_2B, NANO_8BIT, TURBO],
        Reason::MostAccurate,
        COHERE_HELD_OUT,
    ),
    (
        "ko",
        &[COHERE_2B, NANO_8BIT, TURBO],
        Reason::MostAccurate,
        COHERE_HELD_OUT,
    ),
    (
        "vi",
        &[COHERE_2B, NANO_8BIT, TURBO],
        Reason::MostAccurate,
        COHERE_HELD_OUT,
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
