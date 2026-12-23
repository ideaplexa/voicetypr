// Cohere Transcribe 2.0 Nano active v5/encoder_v3 generation.
// Keep byte sizes and digests in exact sync with `CohereModelPins` in
// `sidecar/parakeet-swift/Sources/CohereModelStore.swift`.

use super::{ParakeetModelPin, ParakeetPinnedFile};

pub(crate) const COHERE_NANO_REVISION: &str = "e7abe35295a4d6e7cea3d8c81655f7223f10b31f";

pub(crate) const COHERE_NANO_Q8_FILES: &[ParakeetPinnedFile] = &[
    ParakeetPinnedFile {
        filename: "alignment_tokenizer.json",
        size: 1639617,
        sha256: "f8cc0473d6eddf38289a2084c3a12bbf211911ff95819fe5f3ee43c113bb1587",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "80194757ad5bf93ade57a102ee9c1dd9af4537eb0d7090d47fcd88b0c2100f4f",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/coremldata.bin",
        size: 738,
        sha256: "3477c0b78200a83872070a506e9dd0ab75118866750d23a3dccd5e35e4960abe",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/metadata.json",
        size: 3485,
        sha256: "55194e468d8359eb432a81b07a4cabe459aeaac8b75d777457e10eb862c206b3",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/model.mil",
        size: 55308,
        sha256: "7574ddbac4741b9bcd635998a5f2f1111e0d191db3e5e971de5c6fc900e54561",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/weights/weight.bin",
        size: 53796416,
        sha256: "f7d7d7f7b0554a406c1955d85b8a018df8e9460b08c18aae1d60f19a93540f2e",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "d0a57fa09e967b8dc6cf4c7eee3f18573851e5fad59f88ec8d9342c87e544393",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/coremldata.bin",
        size: 708,
        sha256: "31d91870cebca71a254aaac74d610a9bfb5255a69e35314b0c4acaf1979fdf56",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/metadata.json",
        size: 4245,
        sha256: "1a6b24a3e0a9061e104950c7cb67f4aba648f8318973b8477b7ed9abc6392bff",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/model.mil",
        size: 22127,
        sha256: "3da561cffc85ae35d080fd3183a937de2d68f98b15a1b5904d47cc5bb928ed9f",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/weights/weight.bin",
        size: 16781184,
        sha256: "9bb78b81803bcbf2e4d194dfebf2e84a96359fc56d94404bab3a80b661d328d7",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5_int8.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "d2db31cba9f1bce69328b494634b0e600c0d3edd6839821d4a143357711fafd3",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5_int8.mlmodelc/coremldata.bin",
        size: 1351,
        sha256: "a9135d4ea66cc3b0458b91426fd82e574e973ce25ffeb974c14db90043fe8725",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5_int8.mlmodelc/metadata.json",
        size: 11006,
        sha256: "2b476dae224f26b5ce2b997e81d6426283435165667e347132ac453c19870395",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5_int8.mlmodelc/model.mil",
        size: 186523,
        sha256: "96d840cbd1117078d602cf2b6015b641f9369322c4acd78f0f2d3f693aed0f86",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5_int8.mlmodelc/weights/weight.bin",
        size: 75859328,
        sha256: "1151b9245a6a68e1fd2479805e6032943ba20e9903d53ec54442602010cf728b",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "c467108ec9242bedfdc18019cd433fd7af1aeaeee579b1ca7282f7cb78cc0287",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/coremldata.bin",
        size: 758,
        sha256: "a8a91233101c67e7cf5b20651960075b78cb84ddfefe5ddcbf2ff364c1505192",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/metadata.json",
        size: 3600,
        sha256: "35483b73da322692e7900ed793e8aa8430a89da6bc436f021fee4d32a2e4a5ab",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/model.mil",
        size: 1276775,
        sha256: "f3e39a468d1056b3aaab655dc1d4a56fc51052c50f5ca75c647e4e72e7b1461a",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/weights/weight.bin",
        size: 359977728,
        sha256: "6c7432dab450c7ada136c3b7efaceaac68cbddfba32c0cf664b07e79c8229475",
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

pub(crate) const COHERE_NANO_F16_FILES: &[ParakeetPinnedFile] = &[
    ParakeetPinnedFile {
        filename: "alignment_tokenizer.json",
        size: 1639617,
        sha256: "f8cc0473d6eddf38289a2084c3a12bbf211911ff95819fe5f3ee43c113bb1587",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "80194757ad5bf93ade57a102ee9c1dd9af4537eb0d7090d47fcd88b0c2100f4f",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/coremldata.bin",
        size: 738,
        sha256: "3477c0b78200a83872070a506e9dd0ab75118866750d23a3dccd5e35e4960abe",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/metadata.json",
        size: 3485,
        sha256: "55194e468d8359eb432a81b07a4cabe459aeaac8b75d777457e10eb862c206b3",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/model.mil",
        size: 55308,
        sha256: "7574ddbac4741b9bcd635998a5f2f1111e0d191db3e5e971de5c6fc900e54561",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/weights/weight.bin",
        size: 53796416,
        sha256: "f7d7d7f7b0554a406c1955d85b8a018df8e9460b08c18aae1d60f19a93540f2e",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "d0a57fa09e967b8dc6cf4c7eee3f18573851e5fad59f88ec8d9342c87e544393",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/coremldata.bin",
        size: 708,
        sha256: "31d91870cebca71a254aaac74d610a9bfb5255a69e35314b0c4acaf1979fdf56",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/metadata.json",
        size: 4245,
        sha256: "1a6b24a3e0a9061e104950c7cb67f4aba648f8318973b8477b7ed9abc6392bff",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/model.mil",
        size: 22127,
        sha256: "3da561cffc85ae35d080fd3183a937de2d68f98b15a1b5904d47cc5bb928ed9f",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/weights/weight.bin",
        size: 16781184,
        sha256: "9bb78b81803bcbf2e4d194dfebf2e84a96359fc56d94404bab3a80b661d328d7",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "949b5884649143ae45e023823b4953fe6d4a34952279008c6e9af18f5ed52170",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5.mlmodelc/coremldata.bin",
        size: 1351,
        sha256: "02bce4ed24806a875b2bf26c9f1c03e8401eb9d918eac83fb2d3eaf75cf31366",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5.mlmodelc/metadata.json",
        size: 10941,
        sha256: "145ff1f21d58824f48d42a0dcb4d85d0b83faf3fad850e8bee75f0cb5da4d830",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5.mlmodelc/model.mil",
        size: 171733,
        sha256: "86eedd9c9cfd0b67947b7b240d50c0252e1f364511e8e6bd99d0997b78aaeefa",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5.mlmodelc/weights/weight.bin",
        size: 151202112,
        sha256: "58fac465074686f129bc02b5e01412b36fe9f708c92f6d3006df6821a88968f2",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "fc59f7238bcc83c37264b606ebca423a43e0febdc0981c3af9cbfa304416012c",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/coremldata.bin",
        size: 758,
        sha256: "94d1cebd1d887379d03cb9cbae599ffb08c2d198d13e7c9ce2b051c91838587f",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/metadata.json",
        size: 3539,
        sha256: "6df011c3f6b833bb6ae49fc9e53ba23132d7cab23f97790d8c3485f57eea945a",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/model.mil",
        size: 1155951,
        sha256: "9f14e5ebfe4c13275b27b0a7a14cfe401a6eb768221fa51f8b05e22c021f805f",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/weights/weight.bin",
        size: 717348480,
        sha256: "88d469357911f49f30aa93c8cb59515a050823a28b735433aaf465b432f7ce41",
    },
    ParakeetPinnedFile {
        filename: "vocab.json",
        size: 322131,
        sha256: "43439bf10b6818ed8df748a119abd0c8bd8d4d783baf5fa470d3a16903311076",
    },
];

pub(crate) const COHERE_NANO_F16_PIN: ParakeetModelPin = ParakeetModelPin {
    revision: COHERE_NANO_REVISION,
    files: COHERE_NANO_F16_FILES,
};
