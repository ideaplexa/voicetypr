//! Immutable Cohere Core ML generation manifests shared by the macOS catalog
//! cache checks. The Swift sidecar is the authority at load time; these sizes
//! and digests let Rust distinguish a current install from an earlier verified
//! generation without treating either one as missing. Keep this file in exact
//! sync with `sidecar/parakeet-swift/Sources/CohereModelStore.swift`.

/// One byte-exact file in an immutable Core ML generation.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct ParakeetPinnedFile {
    pub filename: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// A Cohere generation pinned to one immutable Hugging Face revision.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct ParakeetModelPin {
    pub revision: &'static str,
    pub files: &'static [ParakeetPinnedFile],
}

pub(crate) const COHERE_NANO_REVISION: &str = "e662d2c9cf781c4a6303f023d99999e8acfcbe87";
pub(crate) const COHERE_FULL_REVISION: &str = "3f6bb6d6f043ce1b3f642a1e879f3aea01ece01c";

pub(crate) const COHERE_NANO_Q8_FILES: &[ParakeetPinnedFile] = &[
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

pub(crate) const COHERE_NANO_F16_FILES: &[ParakeetPinnedFile] = &[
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

pub(crate) const COHERE_FULL_F16_FILES: &[ParakeetPinnedFile] = &[
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "ceee88110bdce7450ccb21e0f7286af986c5acb8f6e7721488776845c14e947f",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/coremldata.bin",
        size: 1623,
        sha256: "d9a0aa9779e24b34c2ea1b26b6dd64aad71794c0f5ae46ddc7e7f212e601555d",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/metadata.json",
        size: 13820,
        sha256: "b6129b912736a3bdfe623f6250a867bdf6f195b462bbcbdd73dcc5ca61738fc5",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/model.mil",
        size: 384935,
        sha256: "55ba0e3730db1446d0fe64ec5bebc6e747acb13643ef199c10b97399cd9b588e",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v3.mlmodelc/weights/weight.bin",
        size: 302232128,
        sha256: "d71006f19f7e9cd97f866df295583a691e7613a2de032f30d108628291e433b0",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "36d7fd4ffdf65c7ce919526544c90c3f3676b511b2bc64fd28105de67568f1d2",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/coremldata.bin",
        size: 540,
        sha256: "fa871747683994d31cb6458a4a0a3628a33cf24ce6d8dedc61475d2d63d2f1e3",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/metadata.json",
        size: 2813,
        sha256: "f51096fb5eac61672ab66a69614ec5eef7f1b31ce706b42f40f61d44e1df08c9",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/model.mil",
        size: 2321010,
        sha256: "2d40435845772c5c5295200276528a98d0e86517376208648fd9e43792c91953",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder.mlmodelc/weights/weight.bin",
        size: 3949896320,
        sha256: "60d281eac35b82692881902d0bdb6cb2eeadd0ccd9d56268f69a350f764fac25",
    },
    ParakeetPinnedFile {
        filename: "vocab.json",
        size: 322131,
        sha256: "43439bf10b6818ed8df748a119abd0c8bd8d4d783baf5fa470d3a16903311076",
    },
];

pub(crate) const COHERE_NANO_Q8_PIN: ParakeetModelPin = ParakeetModelPin {
    revision: COHERE_NANO_REVISION,
    files: COHERE_NANO_Q8_FILES,
};

pub(crate) const COHERE_NANO_F16_PIN: ParakeetModelPin = ParakeetModelPin {
    revision: COHERE_NANO_REVISION,
    files: COHERE_NANO_F16_FILES,
};

pub(crate) const COHERE_FULL_F16_PIN: ParakeetModelPin = ParakeetModelPin {
    revision: COHERE_FULL_REVISION,
    files: COHERE_FULL_F16_FILES,
};
