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

pub(crate) const COHERE_FULL_Q8_REVISION: &str = "7e55105d7e9c73699685a53df293f0227340a111";

pub(crate) const COHERE_FULL_Q8_FILES: &[ParakeetPinnedFile] = &[
    ParakeetPinnedFile {
        filename: "alignment_tokenizer.json",
        size: 1639617,
        sha256: "f8cc0473d6eddf38289a2084c3a12bbf211911ff95819fe5f3ee43c113bb1587",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "3dca19976f6a69fa514335ab7f7d331e4764de30a667963d1951167eca972fab",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/coremldata.bin",
        size: 738,
        sha256: "5315c4ff415291e1e9fafe7c4a101330d1a9b2dcebab1795bfae691b15b6eee7",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/metadata.json",
        size: 3489,
        sha256: "2329a33037e1c8becdfae15239b66eccc614d0e842d8d6cb77e2f7cab386acbe",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/model.mil",
        size: 55316,
        sha256: "4a589f873aa1a1a67b81b2f5a68d018448879e33aef2a835ba7319f9c750f932",
    },
    ParakeetPinnedFile {
        filename: "cohere_alignment_head.mlmodelc/weights/weight.bin",
        size: 84969024,
        sha256: "c2b334e9ea35e62542153ff8e3408cf215150f1257641a3cc64979ec2b91617f",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "cb3554cefd2b1cd94daa244af33b02239d6d7a6ee2e7a5a312018bffd40b5744",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/coremldata.bin",
        size: 940,
        sha256: "873a3fe6af81395ebbe232d27e88801e9b0053f6fcedfd50a7c7ddc8be64a56d",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/metadata.json",
        size: 6777,
        sha256: "b914afd381683a0f49c56bd4a48a64b2e8412be4f68418cb054796bf94958b9d",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/model.mil",
        size: 43865,
        sha256: "7e7387203ada46f0f4cc779c9445206e27aa61a024d7ad76a54de5e19e4805c5",
    },
    ParakeetPinnedFile {
        filename: "cohere_cross_kv.mlmodelc/weights/weight.bin",
        size: 33560192,
        sha256: "6c07f51721a18b68fcea4bf4538dd88989b3cbf23ba9daa9c9b11be614a72dcb",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5_int8.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "4c9d6e635470556ed1c2610f13a95186d70fcc5ef1ffcb40c72fff2c17f29b2e",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5_int8.mlmodelc/coremldata.bin",
        size: 2079,
        sha256: "54a4eff1c49b76f3b75a09f57fd04401313158295a29ac2a29f63785f09fbd80",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5_int8.mlmodelc/metadata.json",
        size: 18627,
        sha256: "67677d8e900b0955cdad0e7ed9221f281d257f537be49cf7b41bdb2530367f18",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5_int8.mlmodelc/model.mil",
        size: 359615,
        sha256: "79faa9ebfe9e0adab0e737986dbdcc2423779e5c92600c70ba22fb6c2ccd55d2",
    },
    ParakeetPinnedFile {
        filename: "cohere_decoder_cache_external_v5_int8.mlmodelc/weights/weight.bin",
        size: 151537728,
        sha256: "bcccaa6c289fc9784566d661192069a02fadc516bf9f6ffecaf9f911d83d38ea",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/analytics/coremldata.bin",
        size: 243,
        sha256: "94cf79497b5fd5944a2b24a1e2a67f566984549a60afbf89a44a1159c77ac638",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/coremldata.bin",
        size: 758,
        sha256: "6afcea3562ded5f9ac8631aea8a0837e7dc6c048d9769de585a0d969d42e9ee5",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/metadata.json",
        size: 3609,
        sha256: "79222caa085c2e861ae2ce1091ad9e2fd31720e6df006f6b16f13a5a1a09f4b2",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/model.mil",
        size: 2496309,
        sha256: "ff880c2d029a68afe689ce633302fdc2b2dcdf3195be13f773b0c810d6904294",
    },
    ParakeetPinnedFile {
        filename: "cohere_encoder_v3.mlmodelc/weights/weight.bin",
        size: 1987398272,
        sha256: "2a61270d1f6070034ee63ea9a0f184fe3787b7de59e54113749e2fa17fbe737c",
    },
    ParakeetPinnedFile {
        filename: "vocab.json",
        size: 322131,
        sha256: "43439bf10b6818ed8df748a119abd0c8bd8d4d783baf5fa470d3a16903311076",
    },
];

pub(crate) const COHERE_FULL_Q8_PIN: ParakeetModelPin = ParakeetModelPin {
    revision: COHERE_FULL_Q8_REVISION,
    files: COHERE_FULL_Q8_FILES,
};
