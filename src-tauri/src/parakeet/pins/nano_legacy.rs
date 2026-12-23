// Cohere Transcribe 2.0 Nano legacy v3 generation accepted for offline installs.
// Keep byte sizes and digests in exact sync with `CohereModelPins` in
// `sidecar/parakeet-swift/Sources/CohereModelStore.swift`.

use super::{ParakeetModelPin, ParakeetPinnedFile};

pub(crate) const COHERE_NANO_LEGACY_REVISION: &str = "e662d2c9cf781c4a6303f023d99999e8acfcbe87";

pub(crate) const COHERE_NANO_Q8_LEGACY_FILES: &[ParakeetPinnedFile] = &[
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "59e1059c7766ca10b1bb9117628781d57bbce5109e99dd43a8bef008ddcc62ad",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/coremldata.bin",
        size: 1127,
        sha256: "4aee9019bf9be03b38543480feb7a76e01a415762bd96474f8f2f591705dd277",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/metadata.json",
        size: 8727,
        sha256: "2b0cea92a591f7870656c67c443da500fd7fcaae1cdb9988f09d077533e8cf45",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/model.mil",
        size: 198499,
        sha256: "664cb97f69c9385d15f3fec2d14dea3fb67bd0d69fed42cbcc83d88182a34d4f",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/weights/weight.bin",
        size: 167981120,
        sha256: "466109cd7329c4c821a9dcd6fe100280aa07a64c7f2882a40788243d6403417f",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "c150fc09c261bf8463ba41155267c03c19dbf2be7312077f32c618e26aee574d",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/coremldata.bin",
        size: 540,
        sha256: "576fc238202d7677759121887a2fc97c904a330cafc08d40dbf77b4d83608769",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/metadata.json",
        size: 2869,
        sha256: "f8514a5765b65fcb6851df62365d1d93b1f2399b587834039532d6e4bf3ee5de",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/model.mil",
        size: 1301280,
        sha256: "2b6bcd7b39131ff3b87268781fdcaa14a8c13cef2fd6cb8b48500e23be20c5b8",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/weights/weight.bin",
        size: 359977728,
        sha256: "6c7432dab450c7ada136c3b7efaceaac68cbddfba32c0cf664b07e79c8229475",
    },
    ParakeetPinnedFile {
        filename: "vocab.json",
        size: 322131,
        sha256: "43439bf10b6818ed8df748a119abd0c8bd8d4d783baf5fa470d3a16903311076",
    },
];

pub(crate) const COHERE_NANO_Q8_LEGACY_PIN: ParakeetModelPin = ParakeetModelPin {
    revision: COHERE_NANO_LEGACY_REVISION,
    files: COHERE_NANO_Q8_LEGACY_FILES,
};

pub(crate) const COHERE_NANO_F16_LEGACY_FILES: &[ParakeetPinnedFile] = &[
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "59e1059c7766ca10b1bb9117628781d57bbce5109e99dd43a8bef008ddcc62ad",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/coremldata.bin",
        size: 1127,
        sha256: "4aee9019bf9be03b38543480feb7a76e01a415762bd96474f8f2f591705dd277",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/metadata.json",
        size: 8727,
        sha256: "2b0cea92a591f7870656c67c443da500fd7fcaae1cdb9988f09d077533e8cf45",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/model.mil",
        size: 198499,
        sha256: "664cb97f69c9385d15f3fec2d14dea3fb67bd0d69fed42cbcc83d88182a34d4f",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/weights/weight.bin",
        size: 167981120,
        sha256: "466109cd7329c4c821a9dcd6fe100280aa07a64c7f2882a40788243d6403417f",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "e32f519b70a7df077ea097ed9d2016338eac53ab55adbb256b5dd23f585281ab",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/coremldata.bin",
        size: 540,
        sha256: "6df4f60d7c53b9ce5b29027eead37fb3408c873b2cfbb16deb66d6dfa1392953",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/metadata.json",
        size: 2808,
        sha256: "059f305dfd76f1c9465e2d614dbe0b213d4c058d7e0a2da5afc855f359ef50b5",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/model.mil",
        size: 1180454,
        sha256: "ad387d47e170583b0210deceb87d271ba9dafb0f47b0878eb094205327950be4",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/weights/weight.bin",
        size: 717348480,
        sha256: "88d469357911f49f30aa93c8cb59515a050823a28b735433aaf465b432f7ce41",
    },
    ParakeetPinnedFile {
        filename: "vocab.json",
        size: 322131,
        sha256: "43439bf10b6818ed8df748a119abd0c8bd8d4d783baf5fa470d3a16903311076",
    },
];

pub(crate) const COHERE_NANO_F16_LEGACY_PIN: ParakeetModelPin = ParakeetModelPin {
    revision: COHERE_NANO_LEGACY_REVISION,
    files: COHERE_NANO_F16_LEGACY_FILES,
};
