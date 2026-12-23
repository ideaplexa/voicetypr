// Cohere Transcribe 2.0 Full generation; unchanged by the Nano v5 hotfix.
// Keep byte sizes and digests in exact sync with `CohereModelPins` in
// `sidecar/parakeet-swift/Sources/CohereModelStore.swift`.

use super::{ParakeetModelPin, ParakeetPinnedFile};

pub(crate) const COHERE_FULL_REVISION: &str = "3f6bb6d6f043ce1b3f642a1e879f3aea01ece01c";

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

pub(crate) const COHERE_FULL_F16_PIN: ParakeetModelPin = ParakeetModelPin {
    revision: COHERE_FULL_REVISION,
    files: COHERE_FULL_F16_FILES,
};
