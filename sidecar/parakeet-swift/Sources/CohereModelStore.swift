@preconcurrency import CoreML
import CryptoKit
import FluidAudio
import Foundation
import os

/// One byte-exact file in a pinned Cohere Core ML generation.
struct CoherePinnedFile: Sendable {
    let size: UInt64
    let sha256: String
}

/// A Cohere generation pinned to an immutable Hugging Face revision. `folder`
/// is the logical install location inside Voicetypr's own FluidAudio model
/// root; revisions can change without moving an existing install.
struct CohereModelPin: Sendable {
    let revision: String
    /// FluidAudio built-in repo when upstream hosts this model under a known
    /// `Repo` case; `nil` for arbitrary Hugging Face repos downloaded directly
    /// via `repoId`.
    let repo: Repo?
    /// Fully qualified Hugging Face repository ID (`owner/name`).
    let repoId: String
    let folder: String
    let subdirectory: String
    /// The exact decoder generation named by this manifest. Passing it
    /// explicitly stops FluidAudio 0.18.8 from probing newer unverified
    /// decoder files in the same folder.
    let decoderVariant: CoherePipeline.DecoderVariant
    /// Optional explicit Core ML compute units passed to `CoherePipeline.loadModels`.
    /// `nil` preserves FluidAudio's default compute-unit selection.
    let encoderComputeUnits: MLComputeUnits?
    let decoderComputeUnits: MLComputeUnits?
    let files: [String: CoherePinnedFile]

    init(
        revision: String,
        repo: Repo,
        folder: String,
        subdirectory: String,
        decoderVariant: CoherePipeline.DecoderVariant,
        encoderComputeUnits: MLComputeUnits? = nil,
        decoderComputeUnits: MLComputeUnits? = nil,
        files: [String: CoherePinnedFile]
    ) {
        self.revision = revision
        self.repo = repo
        self.repoId = repo.remotePath
        self.folder = folder
        self.subdirectory = subdirectory
        self.decoderVariant = decoderVariant
        self.encoderComputeUnits = encoderComputeUnits
        self.decoderComputeUnits = decoderComputeUnits
        self.files = files
    }

    init(
        revision: String,
        repoId: String,
        folder: String,
        subdirectory: String,
        decoderVariant: CoherePipeline.DecoderVariant,
        encoderComputeUnits: MLComputeUnits? = nil,
        decoderComputeUnits: MLComputeUnits? = nil,
        files: [String: CoherePinnedFile]
    ) {
        self.revision = revision
        self.repo = nil
        self.repoId = repoId
        self.folder = folder
        self.subdirectory = subdirectory
        self.decoderVariant = decoderVariant
        self.encoderComputeUnits = encoderComputeUnits
        self.decoderComputeUnits = decoderComputeUnits
        self.files = files
    }

    var totalBytes: UInt64 {
        files.values.reduce(0) { $0 + $1.size }
    }

    var directory: URL {
        directory(in: CohereModelStore.modelRoot)
    }

    func directory(in root: URL) -> URL {
        root.appendingPathComponent(folder, isDirectory: true)
    }
}

// Keep these revisions, byte sizes and digests in exact sync with the module
// tree rooted at `src-tauri/src/parakeet/pins.rs`; Rust uses its copy only for
// catalog and update state, while this store remains the load-time authority.
enum CohereModelPins {
    static let nanoQ8 = CohereModelPin(
        revision: "e7abe35295a4d6e7cea3d8c81655f7223f10b31f",
        repo: .cohereTranscribe2NanoCoreml,
        folder: "cohere-transcribe-2.0-nano/q8",
        subdirectory: "q8",
        decoderVariant: .v5Int8,
        files: [
            "alignment_tokenizer.json": CoherePinnedFile(size: 1639617, sha256: "f8cc0473d6eddf38289a2084c3a12bbf211911ff95819fe5f3ee43c113bb1587"),
            "cohere_alignment_head.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "80194757ad5bf93ade57a102ee9c1dd9af4537eb0d7090d47fcd88b0c2100f4f"),
            "cohere_alignment_head.mlmodelc/coremldata.bin": CoherePinnedFile(size: 738, sha256: "3477c0b78200a83872070a506e9dd0ab75118866750d23a3dccd5e35e4960abe"),
            "cohere_alignment_head.mlmodelc/metadata.json": CoherePinnedFile(size: 3485, sha256: "55194e468d8359eb432a81b07a4cabe459aeaac8b75d777457e10eb862c206b3"),
            "cohere_alignment_head.mlmodelc/model.mil": CoherePinnedFile(size: 55308, sha256: "7574ddbac4741b9bcd635998a5f2f1111e0d191db3e5e971de5c6fc900e54561"),
            "cohere_alignment_head.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 53796416, sha256: "f7d7d7f7b0554a406c1955d85b8a018df8e9460b08c18aae1d60f19a93540f2e"),
            "cohere_cross_kv.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "d0a57fa09e967b8dc6cf4c7eee3f18573851e5fad59f88ec8d9342c87e544393"),
            "cohere_cross_kv.mlmodelc/coremldata.bin": CoherePinnedFile(size: 708, sha256: "31d91870cebca71a254aaac74d610a9bfb5255a69e35314b0c4acaf1979fdf56"),
            "cohere_cross_kv.mlmodelc/metadata.json": CoherePinnedFile(size: 4245, sha256: "1a6b24a3e0a9061e104950c7cb67f4aba648f8318973b8477b7ed9abc6392bff"),
            "cohere_cross_kv.mlmodelc/model.mil": CoherePinnedFile(size: 22127, sha256: "3da561cffc85ae35d080fd3183a937de2d68f98b15a1b5904d47cc5bb928ed9f"),
            "cohere_cross_kv.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 16781184, sha256: "9bb78b81803bcbf2e4d194dfebf2e84a96359fc56d94404bab3a80b661d328d7"),
            "cohere_decoder_cache_external_v5_int8.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "d2db31cba9f1bce69328b494634b0e600c0d3edd6839821d4a143357711fafd3"),
            "cohere_decoder_cache_external_v5_int8.mlmodelc/coremldata.bin": CoherePinnedFile(size: 1351, sha256: "a9135d4ea66cc3b0458b91426fd82e574e973ce25ffeb974c14db90043fe8725"),
            "cohere_decoder_cache_external_v5_int8.mlmodelc/metadata.json": CoherePinnedFile(size: 11006, sha256: "2b476dae224f26b5ce2b997e81d6426283435165667e347132ac453c19870395"),
            "cohere_decoder_cache_external_v5_int8.mlmodelc/model.mil": CoherePinnedFile(size: 186523, sha256: "96d840cbd1117078d602cf2b6015b641f9369322c4acd78f0f2d3f693aed0f86"),
            "cohere_decoder_cache_external_v5_int8.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 75859328, sha256: "1151b9245a6a68e1fd2479805e6032943ba20e9903d53ec54442602010cf728b"),
            "cohere_encoder_v3.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "c467108ec9242bedfdc18019cd433fd7af1aeaeee579b1ca7282f7cb78cc0287"),
            "cohere_encoder_v3.mlmodelc/coremldata.bin": CoherePinnedFile(size: 758, sha256: "a8a91233101c67e7cf5b20651960075b78cb84ddfefe5ddcbf2ff364c1505192"),
            "cohere_encoder_v3.mlmodelc/metadata.json": CoherePinnedFile(size: 3600, sha256: "35483b73da322692e7900ed793e8aa8430a89da6bc436f021fee4d32a2e4a5ab"),
            "cohere_encoder_v3.mlmodelc/model.mil": CoherePinnedFile(size: 1276775, sha256: "f3e39a468d1056b3aaab655dc1d4a56fc51052c50f5ca75c647e4e72e7b1461a"),
            "cohere_encoder_v3.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 359977728, sha256: "6c7432dab450c7ada136c3b7efaceaac68cbddfba32c0cf664b07e79c8229475"),
            "vocab.json": CoherePinnedFile(size: 322131, sha256: "43439bf10b6818ed8df748a119abd0c8bd8d4d783baf5fa470d3a16903311076"),
        ]
    )

    static let nanoF16 = CohereModelPin(
        revision: "e7abe35295a4d6e7cea3d8c81655f7223f10b31f",
        repo: .cohereTranscribe2NanoCoreml,
        folder: "cohere-transcribe-2.0-nano/f16",
        subdirectory: "f16",
        decoderVariant: .v5,
        files: [
            "alignment_tokenizer.json": CoherePinnedFile(size: 1639617, sha256: "f8cc0473d6eddf38289a2084c3a12bbf211911ff95819fe5f3ee43c113bb1587"),
            "cohere_alignment_head.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "80194757ad5bf93ade57a102ee9c1dd9af4537eb0d7090d47fcd88b0c2100f4f"),
            "cohere_alignment_head.mlmodelc/coremldata.bin": CoherePinnedFile(size: 738, sha256: "3477c0b78200a83872070a506e9dd0ab75118866750d23a3dccd5e35e4960abe"),
            "cohere_alignment_head.mlmodelc/metadata.json": CoherePinnedFile(size: 3485, sha256: "55194e468d8359eb432a81b07a4cabe459aeaac8b75d777457e10eb862c206b3"),
            "cohere_alignment_head.mlmodelc/model.mil": CoherePinnedFile(size: 55308, sha256: "7574ddbac4741b9bcd635998a5f2f1111e0d191db3e5e971de5c6fc900e54561"),
            "cohere_alignment_head.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 53796416, sha256: "f7d7d7f7b0554a406c1955d85b8a018df8e9460b08c18aae1d60f19a93540f2e"),
            "cohere_cross_kv.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "d0a57fa09e967b8dc6cf4c7eee3f18573851e5fad59f88ec8d9342c87e544393"),
            "cohere_cross_kv.mlmodelc/coremldata.bin": CoherePinnedFile(size: 708, sha256: "31d91870cebca71a254aaac74d610a9bfb5255a69e35314b0c4acaf1979fdf56"),
            "cohere_cross_kv.mlmodelc/metadata.json": CoherePinnedFile(size: 4245, sha256: "1a6b24a3e0a9061e104950c7cb67f4aba648f8318973b8477b7ed9abc6392bff"),
            "cohere_cross_kv.mlmodelc/model.mil": CoherePinnedFile(size: 22127, sha256: "3da561cffc85ae35d080fd3183a937de2d68f98b15a1b5904d47cc5bb928ed9f"),
            "cohere_cross_kv.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 16781184, sha256: "9bb78b81803bcbf2e4d194dfebf2e84a96359fc56d94404bab3a80b661d328d7"),
            "cohere_decoder_cache_external_v5.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "949b5884649143ae45e023823b4953fe6d4a34952279008c6e9af18f5ed52170"),
            "cohere_decoder_cache_external_v5.mlmodelc/coremldata.bin": CoherePinnedFile(size: 1351, sha256: "02bce4ed24806a875b2bf26c9f1c03e8401eb9d918eac83fb2d3eaf75cf31366"),
            "cohere_decoder_cache_external_v5.mlmodelc/metadata.json": CoherePinnedFile(size: 10941, sha256: "145ff1f21d58824f48d42a0dcb4d85d0b83faf3fad850e8bee75f0cb5da4d830"),
            "cohere_decoder_cache_external_v5.mlmodelc/model.mil": CoherePinnedFile(size: 171733, sha256: "86eedd9c9cfd0b67947b7b240d50c0252e1f364511e8e6bd99d0997b78aaeefa"),
            "cohere_decoder_cache_external_v5.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 151202112, sha256: "58fac465074686f129bc02b5e01412b36fe9f708c92f6d3006df6821a88968f2"),
            "cohere_encoder_v3.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "fc59f7238bcc83c37264b606ebca423a43e0febdc0981c3af9cbfa304416012c"),
            "cohere_encoder_v3.mlmodelc/coremldata.bin": CoherePinnedFile(size: 758, sha256: "94d1cebd1d887379d03cb9cbae599ffb08c2d198d13e7c9ce2b051c91838587f"),
            "cohere_encoder_v3.mlmodelc/metadata.json": CoherePinnedFile(size: 3539, sha256: "6df011c3f6b833bb6ae49fc9e53ba23132d7cab23f97790d8c3485f57eea945a"),
            "cohere_encoder_v3.mlmodelc/model.mil": CoherePinnedFile(size: 1155951, sha256: "9f14e5ebfe4c13275b27b0a7a14cfe401a6eb768221fa51f8b05e22c021f805f"),
            "cohere_encoder_v3.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 717348480, sha256: "88d469357911f49f30aa93c8cb59515a050823a28b735433aaf465b432f7ce41"),
            "vocab.json": CoherePinnedFile(size: 322131, sha256: "43439bf10b6818ed8df748a119abd0c8bd8d4d783baf5fa470d3a16903311076"),
        ]
    )

    static let nanoQ8Legacy = CohereModelPin(
        revision: "e662d2c9cf781c4a6303f023d99999e8acfcbe87",
        repo: .cohereTranscribe2NanoCoreml,
        folder: "cohere-transcribe-2.0-nano/q8",
        subdirectory: "q8",
        decoderVariant: .v3,
        files: [
            "cohere_decoder_cache_external_v3.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "59e1059c7766ca10b1bb9117628781d57bbce5109e99dd43a8bef008ddcc62ad"),
            "cohere_decoder_cache_external_v3.mlmodelc/coremldata.bin": CoherePinnedFile(size: 1127, sha256: "4aee9019bf9be03b38543480feb7a76e01a415762bd96474f8f2f591705dd277"),
            "cohere_decoder_cache_external_v3.mlmodelc/metadata.json": CoherePinnedFile(size: 8727, sha256: "2b0cea92a591f7870656c67c443da500fd7fcaae1cdb9988f09d077533e8cf45"),
            "cohere_decoder_cache_external_v3.mlmodelc/model.mil": CoherePinnedFile(size: 198499, sha256: "664cb97f69c9385d15f3fec2d14dea3fb67bd0d69fed42cbcc83d88182a34d4f"),
            "cohere_decoder_cache_external_v3.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 167981120, sha256: "466109cd7329c4c821a9dcd6fe100280aa07a64c7f2882a40788243d6403417f"),
            "cohere_encoder.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "c150fc09c261bf8463ba41155267c03c19dbf2be7312077f32c618e26aee574d"),
            "cohere_encoder.mlmodelc/coremldata.bin": CoherePinnedFile(size: 540, sha256: "576fc238202d7677759121887a2fc97c904a330cafc08d40dbf77b4d83608769"),
            "cohere_encoder.mlmodelc/metadata.json": CoherePinnedFile(size: 2869, sha256: "f8514a5765b65fcb6851df62365d1d93b1f2399b587834039532d6e4bf3ee5de"),
            "cohere_encoder.mlmodelc/model.mil": CoherePinnedFile(size: 1301280, sha256: "2b6bcd7b39131ff3b87268781fdcaa14a8c13cef2fd6cb8b48500e23be20c5b8"),
            "cohere_encoder.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 359977728, sha256: "6c7432dab450c7ada136c3b7efaceaac68cbddfba32c0cf664b07e79c8229475"),
            "vocab.json": CoherePinnedFile(size: 322131, sha256: "43439bf10b6818ed8df748a119abd0c8bd8d4d783baf5fa470d3a16903311076"),
        ]
    )

    static let nanoF16Legacy = CohereModelPin(
        revision: "e662d2c9cf781c4a6303f023d99999e8acfcbe87",
        repo: .cohereTranscribe2NanoCoreml,
        folder: "cohere-transcribe-2.0-nano/f16",
        subdirectory: "f16",
        decoderVariant: .v3,
        files: [
            "cohere_decoder_cache_external_v3.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "59e1059c7766ca10b1bb9117628781d57bbce5109e99dd43a8bef008ddcc62ad"),
            "cohere_decoder_cache_external_v3.mlmodelc/coremldata.bin": CoherePinnedFile(size: 1127, sha256: "4aee9019bf9be03b38543480feb7a76e01a415762bd96474f8f2f591705dd277"),
            "cohere_decoder_cache_external_v3.mlmodelc/metadata.json": CoherePinnedFile(size: 8727, sha256: "2b0cea92a591f7870656c67c443da500fd7fcaae1cdb9988f09d077533e8cf45"),
            "cohere_decoder_cache_external_v3.mlmodelc/model.mil": CoherePinnedFile(size: 198499, sha256: "664cb97f69c9385d15f3fec2d14dea3fb67bd0d69fed42cbcc83d88182a34d4f"),
            "cohere_decoder_cache_external_v3.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 167981120, sha256: "466109cd7329c4c821a9dcd6fe100280aa07a64c7f2882a40788243d6403417f"),
            "cohere_encoder.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "e32f519b70a7df077ea097ed9d2016338eac53ab55adbb256b5dd23f585281ab"),
            "cohere_encoder.mlmodelc/coremldata.bin": CoherePinnedFile(size: 540, sha256: "6df4f60d7c53b9ce5b29027eead37fb3408c873b2cfbb16deb66d6dfa1392953"),
            "cohere_encoder.mlmodelc/metadata.json": CoherePinnedFile(size: 2808, sha256: "059f305dfd76f1c9465e2d614dbe0b213d4c058d7e0a2da5afc855f359ef50b5"),
            "cohere_encoder.mlmodelc/model.mil": CoherePinnedFile(size: 1180454, sha256: "ad387d47e170583b0210deceb87d271ba9dafb0f47b0878eb094205327950be4"),
            "cohere_encoder.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 717348480, sha256: "88d469357911f49f30aa93c8cb59515a050823a28b735433aaf465b432f7ce41"),
            "vocab.json": CoherePinnedFile(size: 322131, sha256: "43439bf10b6818ed8df748a119abd0c8bd8d4d783baf5fa470d3a16903311076"),
        ]
    )

    static let full8bit = CohereModelPin(
        revision: "7e55105d7e9c73699685a53df293f0227340a111",
        repoId: "ideaplexa/cohere-transcribe-2.0-coreml",
        folder: "cohere-transcribe-2.0/q8",
        subdirectory: "q8",
        decoderVariant: .v5Int8,
        encoderComputeUnits: .cpuAndNeuralEngine,
        decoderComputeUnits: .cpuOnly,
        files: [
            "alignment_tokenizer.json": CoherePinnedFile(size: 1639617, sha256: "f8cc0473d6eddf38289a2084c3a12bbf211911ff95819fe5f3ee43c113bb1587"),
            "cohere_alignment_head.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "3dca19976f6a69fa514335ab7f7d331e4764de30a667963d1951167eca972fab"),
            "cohere_alignment_head.mlmodelc/coremldata.bin": CoherePinnedFile(size: 738, sha256: "5315c4ff415291e1e9fafe7c4a101330d1a9b2dcebab1795bfae691b15b6eee7"),
            "cohere_alignment_head.mlmodelc/metadata.json": CoherePinnedFile(size: 3489, sha256: "2329a33037e1c8becdfae15239b66eccc614d0e842d8d6cb77e2f7cab386acbe"),
            "cohere_alignment_head.mlmodelc/model.mil": CoherePinnedFile(size: 55316, sha256: "4a589f873aa1a1a67b81b2f5a68d018448879e33aef2a835ba7319f9c750f932"),
            "cohere_alignment_head.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 84969024, sha256: "c2b334e9ea35e62542153ff8e3408cf215150f1257641a3cc64979ec2b91617f"),
            "cohere_cross_kv.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "cb3554cefd2b1cd94daa244af33b02239d6d7a6ee2e7a5a312018bffd40b5744"),
            "cohere_cross_kv.mlmodelc/coremldata.bin": CoherePinnedFile(size: 940, sha256: "873a3fe6af81395ebbe232d27e88801e9b0053f6fcedfd50a7c7ddc8be64a56d"),
            "cohere_cross_kv.mlmodelc/metadata.json": CoherePinnedFile(size: 6777, sha256: "b914afd381683a0f49c56bd4a48a64b2e8412be4f68418cb054796bf94958b9d"),
            "cohere_cross_kv.mlmodelc/model.mil": CoherePinnedFile(size: 43865, sha256: "7e7387203ada46f0f4cc779c9445206e27aa61a024d7ad76a54de5e19e4805c5"),
            "cohere_cross_kv.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 33560192, sha256: "6c07f51721a18b68fcea4bf4538dd88989b3cbf23ba9daa9c9b11be614a72dcb"),
            "cohere_decoder_cache_external_v5_int8.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "4c9d6e635470556ed1c2610f13a95186d70fcc5ef1ffcb40c72fff2c17f29b2e"),
            "cohere_decoder_cache_external_v5_int8.mlmodelc/coremldata.bin": CoherePinnedFile(size: 2079, sha256: "54a4eff1c49b76f3b75a09f57fd04401313158295a29ac2a29f63785f09fbd80"),
            "cohere_decoder_cache_external_v5_int8.mlmodelc/metadata.json": CoherePinnedFile(size: 18627, sha256: "67677d8e900b0955cdad0e7ed9221f281d257f537be49cf7b41bdb2530367f18"),
            "cohere_decoder_cache_external_v5_int8.mlmodelc/model.mil": CoherePinnedFile(size: 359615, sha256: "79faa9ebfe9e0adab0e737986dbdcc2423779e5c92600c70ba22fb6c2ccd55d2"),
            "cohere_decoder_cache_external_v5_int8.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 151537728, sha256: "bcccaa6c289fc9784566d661192069a02fadc516bf9f6ffecaf9f911d83d38ea"),
            "cohere_encoder_v3.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "94cf79497b5fd5944a2b24a1e2a67f566984549a60afbf89a44a1159c77ac638"),
            "cohere_encoder_v3.mlmodelc/coremldata.bin": CoherePinnedFile(size: 758, sha256: "6afcea3562ded5f9ac8631aea8a0837e7dc6c048d9769de585a0d969d42e9ee5"),
            "cohere_encoder_v3.mlmodelc/metadata.json": CoherePinnedFile(size: 3609, sha256: "79222caa085c2e861ae2ce1091ad9e2fd31720e6df006f6b16f13a5a1a09f4b2"),
            "cohere_encoder_v3.mlmodelc/model.mil": CoherePinnedFile(size: 2496309, sha256: "ff880c2d029a68afe689ce633302fdc2b2dcdf3195be13f773b0c810d6904294"),
            "cohere_encoder_v3.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 1987398272, sha256: "2a61270d1f6070034ee63ea9a0f184fe3787b7de59e54113749e2fa17fbe737c"),
            "vocab.json": CoherePinnedFile(size: 322131, sha256: "43439bf10b6818ed8df748a119abd0c8bd8d4d783baf5fa470d3a16903311076"),
        ]
    )

    static let fullF16 = CohereModelPin(
        revision: "3f6bb6d6f043ce1b3f642a1e879f3aea01ece01c",
        repo: .cohereTranscribe2Coreml,
        folder: "cohere-transcribe-2.0/f16",
        subdirectory: "f16",
        decoderVariant: .v3,
        files: [
            "cohere_decoder_cache_external_v3.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "ceee88110bdce7450ccb21e0f7286af986c5acb8f6e7721488776845c14e947f"),
            "cohere_decoder_cache_external_v3.mlmodelc/coremldata.bin": CoherePinnedFile(size: 1623, sha256: "d9a0aa9779e24b34c2ea1b26b6dd64aad71794c0f5ae46ddc7e7f212e601555d"),
            "cohere_decoder_cache_external_v3.mlmodelc/metadata.json": CoherePinnedFile(size: 13820, sha256: "b6129b912736a3bdfe623f6250a867bdf6f195b462bbcbdd73dcc5ca61738fc5"),
            "cohere_decoder_cache_external_v3.mlmodelc/model.mil": CoherePinnedFile(size: 384935, sha256: "55ba0e3730db1446d0fe64ec5bebc6e747acb13643ef199c10b97399cd9b588e"),
            "cohere_decoder_cache_external_v3.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 302232128, sha256: "d71006f19f7e9cd97f866df295583a691e7613a2de032f30d108628291e433b0"),
            "cohere_encoder.mlmodelc/analytics/coremldata.bin": CoherePinnedFile(size: 243, sha256: "36d7fd4ffdf65c7ce919526544c90c3f3676b511b2bc64fd28105de67568f1d2"),
            "cohere_encoder.mlmodelc/coremldata.bin": CoherePinnedFile(size: 540, sha256: "fa871747683994d31cb6458a4a0a3628a33cf24ce6d8dedc61475d2d63d2f1e3"),
            "cohere_encoder.mlmodelc/metadata.json": CoherePinnedFile(size: 2813, sha256: "f51096fb5eac61672ab66a69614ec5eef7f1b31ce706b42f40f61d44e1df08c9"),
            "cohere_encoder.mlmodelc/model.mil": CoherePinnedFile(size: 2321010, sha256: "2d40435845772c5c5295200276528a98d0e86517376208648fd9e43792c91953"),
            "cohere_encoder.mlmodelc/weights/weight.bin": CoherePinnedFile(size: 3949896320, sha256: "60d281eac35b82692881902d0bdb6cb2eeadd0ccd9d56268f69a350f764fac25"),
            "vocab.json": CoherePinnedFile(size: 322131, sha256: "43439bf10b6818ed8df748a119abd0c8bd8d4d783baf5fa470d3a16903311076"),
        ]
    )
}

enum CohereStoreError: Error, Equatable {
    case cancelled
    case network
    case writeFailed
    case insufficientDiskSpace
    case checksumMismatch
    case ambiguousFiles
    case installFailed
}

struct CohereInstalledPin {
    let pin: CohereModelPin
    let directory: URL
    let isLegacy: Bool
}

/// Transactional filesystem store for Cohere model generations. Downloads are
/// written to a sibling staging directory, verified and test-loaded there, and
/// only then swapped into the active directory. Ordinary verification never
/// mutates or deletes an install.
enum CohereModelStore {
    static let revisionMarkerFile = ".voicetypr-revision"

    static var modelRoot: URL {
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/FluidAudio/Models/voicetypr", isDirectory: true)
    }

    /// Returns the newest usable generation without changing anything on disk.
    /// Either the current or declared legacy manifest is a valid offline install.
    static func installedPin(
        current: CohereModelPin,
        legacy: CohereModelPin?,
        root: URL = modelRoot
    ) -> CohereInstalledPin? {
        let activeDirectory = current.directory(in: root)
        if verifyManifest(in: activeDirectory, pin: current) {
            return CohereInstalledPin(pin: current, directory: activeDirectory, isLegacy: false)
        }
        guard let legacy else { return nil }
        let legacyDirectory = legacy.directory(in: root)
        guard verifyManifest(in: legacyDirectory, pin: legacy) else { return nil }
        return CohereInstalledPin(pin: legacy, directory: legacyDirectory, isLegacy: true)
    }

    /// The first pinned file, in path order, that is missing, has the wrong
    /// byte size, or whose SHA-256 differs. This check is read-only.
    static func firstMismatch(in directory: URL, pin: CohereModelPin) -> String? {
        pin.files.keys.sorted().first { path in
            guard let pinned = pin.files[path] else { return true }
            return !fileMatches(directory.appendingPathComponent(path), pinned: pinned)
        }
    }

    /// Full load-time verification for one pinned generation: every pinned
    /// file matches byte-for-byte, and no non-hidden top-level model file or
    /// `.mlmodelc` bundle sits outside that manifest. The extra-entry check is
    /// load-bearing with FluidAudio 0.18.8, whose loader probes newer encoder
    /// and decoder bundle names in the same directory. Hidden cache bookkeeping
    /// (`.fluidaudio-revision`, `.voicetypr-revision`, `.DS_Store`) is not a
    /// model input and does not make an install ambiguous.
    static func verifyManifest(in directory: URL, pin: CohereModelPin) -> Bool {
        firstMismatch(in: directory, pin: pin) == nil
            && unexpectedTopLevelEntry(in: directory, pin: pin) == nil
    }

    static func verifyAnyManifest(
        in directory: URL,
        current: CohereModelPin,
        legacy: CohereModelPin?
    ) -> Bool {
        if verifyManifest(in: directory, pin: current) { return true }
        guard let legacy else { return false }
        return verifyManifest(in: directory, pin: legacy)
    }

    static func unexpectedTopLevelEntry(in directory: URL, pin: CohereModelPin) -> String? {
        guard let entries = try? FileManager.default.contentsOfDirectory(atPath: directory.path) else {
            return "<unreadable>"
        }
        var allowed = Set<String>()
        for path in pin.files.keys {
            if let topLevel = path.split(separator: "/").first {
                allowed.insert(String(topLevel))
            }
        }
        for entry in entries.sorted() {
            if entry.hasPrefix(".") || allowed.contains(entry) { continue }
            return entry
        }
        return nil
    }

    /// Downloads, verifies, test-loads and publishes one generation. The
    /// active directory is not touched until every pinned file in staging has
    /// passed size + SHA-256 verification and `load` has succeeded on staging.
    /// Any failure removes only staging.
    @MainActor
    static func install<Loaded>(
        pin: CohereModelPin,
        legacy: CohereModelPin? = nil,
        root: URL = modelRoot,
        download: (URL, @escaping @Sendable (UInt64, UInt64) -> Void) async throws -> Void,
        load: (URL) async throws -> Loaded,
        willLoad: @Sendable () -> Void,
        progress: @escaping @Sendable (Double) -> Void
    ) async throws -> Loaded {
        recoverTransactions(for: pin, legacy: legacy, root: root)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        try ensureDiskSpace(for: pin, root: root)
        let transaction = uniqueSibling(of: pin.directory(in: root), label: "staging")
        // ModelHub preserves the remote precision subdirectory below its
        // destination. Keep the same shape inside the transaction: the outer
        // `<dir>.staging-*` is disposable transaction state, and the inner
        // directory holds the exact file tree that can be published.
        // Its leaf is the remote precision subdirectory because ModelHub
        // writes `<destination>/<subdirectory>/<remote file>`.
        let staging = transaction.appendingPathComponent(pin.subdirectory, isDirectory: true)
        do {
            try await download(staging) { completed, total in
                guard total > 0 else { return }
                progress(min(1.0, Double(completed) / Double(total)))
            }
            guard firstMismatch(in: staging, pin: pin) == nil else {
                throw CohereStoreError.checksumMismatch
            }
            guard unexpectedTopLevelEntry(in: staging, pin: pin) == nil else {
                throw CohereStoreError.ambiguousFiles
            }
            do {
                try pin.revision.write(
                    to: staging.appendingPathComponent(revisionMarkerFile),
                    atomically: true,
                    encoding: .utf8
                )
            } catch {
                throw CohereStoreError.writeFailed
            }
            willLoad()
            let loaded = try await load(staging)
            try publish(staging: staging, pin: pin, root: root)
            removeIfInsideManagedRoot(transaction, root: root)
            return loaded
        } catch is CancellationError {
            removeIfInsideManagedRoot(transaction, root: root)
            recoverTransactions(for: pin, legacy: legacy, root: root)
            throw CohereStoreError.cancelled
        } catch {
            removeIfInsideManagedRoot(transaction, root: root)
            // A failure inside the publish window can leave the previous
            // install only in `.old-*` (for example if the direct rollback
            // also failed). Recover it immediately rather than waiting for
            // the next sidecar start.
            recoverTransactions(for: pin, legacy: legacy, root: root)
            throw error
        }
    }

    /// Resolves the Hugging Face download URL for one pinned file at the pin's
    /// immutable revision (`https://huggingface.co/<repoId>/resolve/<revision>/<subdirectory>/<path>`).
    static func resolveURL(for pin: CohereModelPin, relativePath: String) throws -> URL {
        let remotePath = pin.subdirectory.isEmpty
            ? relativePath
            : "\(pin.subdirectory)/\(relativePath)"
        let encodedPath = remotePath
            .split(separator: "/")
            .map { segment in
                String(segment).addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? String(segment)
            }
            .joined(separator: "/")
        return try ModelRegistry.resolveModel(pin.repoId, encodedPath, revision: pin.revision)
    }

    /// Fetches every pinned file at its immutable revision into `staging`.
    /// `staging` is the inner precision directory inside the transaction, so
    /// its parent has the repo-root shape ModelHub's subdirectory downloader
    /// writes into. The pinned manifest filter keeps newly added upstream
    /// files out of the install until Voicetypr pins them explicitly.
    static func downloadPinnedFiles(
        _ pin: CohereModelPin,
        into staging: URL,
        progress: @escaping @Sendable (UInt64, UInt64) -> Void
    ) async throws {
        guard let repo = pin.repo else {
            try await downloadDirectPinnedFiles(pin, into: staging, progress: progress)
            return
        }
        let totalBytes = pin.totalBytes
        let maxFileBytes = pin.files.values.map(\.size).max() ?? 0
        do {
            try await ModelHub.download(
                repo,
                subdirectory: pin.subdirectory,
                to: staging.deletingLastPathComponent(),
                config: DownloadConfig(maxFileBytes: Int64(maxFileBytes), maxTotalBytes: Int64(totalBytes)),
                progressHandler: { downloadProgress in
                    guard case .downloading = downloadProgress.phase else { return }
                    let fraction = max(0.0, min(1.0, downloadProgress.fractionCompleted))
                    progress(UInt64((Double(totalBytes) * fraction).rounded()), totalBytes)
                },
                shouldSkip: { remotePath in
                    !includesRemotePath(remotePath, in: pin)
                }
            )
        } catch is CancellationError {
            throw CohereStoreError.cancelled
        } catch {
            if (error as? URLError)?.code == .cancelled {
                throw CohereStoreError.cancelled
            }
            if isOutOfSpace(error) {
                throw CohereStoreError.insufficientDiskSpace
            }
            if let downloadError = error as? DownloadError {
                switch downloadError {
                case .invalidArtifact, .sizeLimitExceeded:
                    throw CohereStoreError.checksumMismatch
                default:
                    break
                }
            }
            throw CohereStoreError.network
        }
    }

    /// Streams every pinned file directly from an arbitrary Hugging Face
    /// `repoId` at `pin.revision` into `staging` without relying on FluidAudio's
    /// closed `Repo` enum. Each file is streamed to disk via `URLSession`
    /// download tasks with bounded concurrency, monotonic byte progress, and
    /// bounded retries for transient HTTP/network failures.
    private static func downloadDirectPinnedFiles(
        _ pin: CohereModelPin,
        into staging: URL,
        progress: @escaping @Sendable (UInt64, UInt64) -> Void
    ) async throws {
        guard !ModelHub.offlineMode else {
            throw CohereStoreError.network
        }
        do {
            try FileManager.default.createDirectory(at: staging, withIntermediateDirectories: true)
        } catch {
            throw isOutOfSpace(error) ? CohereStoreError.insufficientDiskSpace : CohereStoreError.writeFailed
        }

        let tracker = DirectDownloadProgressTracker(totalBytes: pin.totalBytes, progress: progress)
        try await withThrowingTaskGroup(of: Void.self) { group in
            for (index, entry) in pin.files.enumerated() {
                if index >= 4 { try await group.next() }
                group.addTask {
                    try await downloadDirectFile(
                        pin: pin, relativePath: entry.key, pinned: entry.value,
                        staging: staging, tracker: tracker
                    )
                }
            }
            try await group.waitForAll()
        }
    }

    private static func downloadDirectFile(
        pin: CohereModelPin,
        relativePath: String,
        pinned: CoherePinnedFile,
        staging: URL,
        tracker: DirectDownloadProgressTracker
    ) async throws {
        let url: URL
        do {
            url = try resolveURL(for: pin, relativePath: relativePath)
        } catch {
            throw CohereStoreError.network
        }
        let destination = staging.appendingPathComponent(relativePath)
        let maxAttempts = 4
        for attempt in 1...maxAttempts {
            try Task.checkCancellation()
            guard !ModelHub.offlineMode else { throw CohereStoreError.network }
            do {
                // Public artifact. Use FluidAudio's proxy configuration without
                // forwarding local credentials to a configurable registry.
                let delegate = PinnedTransfer(path: relativePath, size: pinned.size, destination: destination, tracker: tracker)
                try await delegate.download(url)
                try Task.checkCancellation()
                tracker.update(path: relativePath, bytes: pinned.size, limit: pinned.size)
                return
            } catch let error as CohereStoreError {
                throw error
            } catch {
                if error is CancellationError || (error as? URLError)?.code == .cancelled {
                    throw CohereStoreError.cancelled
                }
                if isOutOfSpace(error) { throw CohereStoreError.insufficientDiskSpace }
                guard error is URLError else { throw CohereStoreError.writeFailed }
                guard attempt < maxAttempts else { throw CohereStoreError.network }
                tracker.update(path: relativePath, bytes: 0, limit: pinned.size)
                try await Task.sleep(nanoseconds: UInt64(1 << (attempt - 1)) * 1_000_000_000)
            }
        }
    }

    private final class DirectDownloadProgressTracker: Sendable {
        private struct State: Sendable {
            var perFile: [String: UInt64] = [:]
            var highestReported: UInt64 = 0
        }

        private let totalBytes: UInt64
        private let progress: @Sendable (UInt64, UInt64) -> Void
        private let state = OSAllocatedUnfairLock(initialState: State())

        init(totalBytes: UInt64, progress: @escaping @Sendable (UInt64, UInt64) -> Void) {
            self.totalBytes = totalBytes
            self.progress = progress
        }

        func update(path: String, bytes: UInt64, limit: UInt64) {
            let clamped = min(bytes, limit)
            state.withLock { state in
                state.perFile[path] = clamped
                let bounded = min(state.perFile.values.reduce(0, +), totalBytes)
                // Avoid a JSON protocol message for every network chunk.
                guard bounded > state.highestReported,
                      bounded == totalBytes || bounded - state.highestReported >= 1_048_576 else { return }
                state.highestReported = bounded
                progress(bounded, totalBytes)
            }
        }
    }

    // Async URLSession.download(from:) delivers only file completion on macOS.
    // Use a session delegate for byte progress during the large encoder transfer.
    private final class PinnedTransfer: NSObject, URLSessionDownloadDelegate, Sendable {
        private let path: String
        private let size: UInt64
        private let destination: URL
        private let tracker: DirectDownloadProgressTracker
        private let pending = OSAllocatedUnfairLock<CheckedContinuation<Void, Error>?>(initialState: nil)

        init(path: String, size: UInt64, destination: URL, tracker: DirectDownloadProgressTracker) {
            self.path = path
            self.size = size
            self.destination = destination
            self.tracker = tracker
        }

        func download(_ url: URL) async throws {
            let session = URLSession(configuration: ModelHub.session.configuration, delegate: self, delegateQueue: nil)
            defer { session.finishTasksAndInvalidate() }
            let task = session.downloadTask(with: url)
            try await withTaskCancellationHandler {
                try await withCheckedThrowingContinuation { continuation in
                    pending.withLock { $0 = continuation }
                    task.resume()
                    if Task.isCancelled { task.cancel() }
                }
            } onCancel: {
                // Cancellation before registration is handled by Task.isCancelled
                // above. Never let a callback race ahead of the continuation.
                if self.pending.withLock({ $0 != nil }) { task.cancel() }
            }
        }

        private func finish(_ result: Result<Void, Error>) {
            let continuation = pending.withLock { current in
                defer { current = nil }
                return current
            }
            continuation?.resume(with: result)
        }

        func urlSession(
            _ session: URLSession, downloadTask: URLSessionDownloadTask,
            didWriteData bytesWritten: Int64, totalBytesWritten: Int64, totalBytesExpectedToWrite: Int64
        ) {
            guard totalBytesWritten >= 0, (downloadTask.response as? HTTPURLResponse)?.statusCode == 200 else { return }
            if UInt64(totalBytesWritten) > size {
                finish(.failure(CohereStoreError.checksumMismatch))
                downloadTask.cancel()
                return
            }
            tracker.update(path: path, bytes: UInt64(totalBytesWritten), limit: size)
        }

        func urlSession(
            _ session: URLSession, downloadTask: URLSessionDownloadTask,
            didFinishDownloadingTo location: URL
        ) {
            finish(Result {
                guard let http = downloadTask.response as? HTTPURLResponse else { throw CohereStoreError.network }
                if http.statusCode == 429 || (500..<600).contains(http.statusCode) {
                    throw URLError(.badServerResponse)
                }
                guard http.statusCode == 200 else { throw CohereStoreError.network }
                let manager = FileManager.default
                let attributes = try manager.attributesOfItem(atPath: location.path)
                guard (attributes[.size] as? NSNumber)?.uint64Value == size else {
                    throw CohereStoreError.checksumMismatch
                }
                try manager.createDirectory(at: destination.deletingLastPathComponent(), withIntermediateDirectories: true)
                try manager.moveItem(at: location, to: destination)
            })
        }

        func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
            // A successful transfer already finished after moving its temporary file.
            finish(.failure(error ?? CohereStoreError.network))
        }
    }

    private static func isOutOfSpace(_ error: Error) -> Bool {
        if case DownloadError.downloadFailed(_, let underlying) = error {
            return isOutOfSpace(underlying)
        }
        let nsError = error as NSError
        return nsError.code == NSFileWriteOutOfSpaceError
            || (nsError.domain == NSPOSIXErrorDomain && nsError.code == ENOSPC)
    }

    private static func includesRemotePath(_ remotePath: String, in pin: CohereModelPin) -> Bool {
        let prefix = pin.subdirectory + "/"
        guard remotePath.hasPrefix(prefix) else { return false }
        let relativePath = String(remotePath.dropFirst(prefix.count))
        return pin.files.keys.contains { pinnedPath in
            pinnedPath == relativePath || pinnedPath.hasPrefix(relativePath + "/")
        }
    }

    /// Removes an installed model and every transaction artifact belonging to
    /// either generation. Unlike startup recovery this never restores backups:
    /// an explicit delete means delete.
    static func delete(
        current: CohereModelPin,
        legacy: CohereModelPin?,
        root: URL = modelRoot
    ) {
        let fileManager = FileManager.default
        let active = current.directory(in: root)
        removeIfInsideManagedRoot(active, root: root)
        removeTransactionArtifacts(for: current, root: root)
        var parents = [active.deletingLastPathComponent()]
        if let legacy, legacy.directory(in: root) != active {
            removeIfInsideManagedRoot(legacy.directory(in: root), root: root)
            removeTransactionArtifacts(for: legacy, root: root)
            parents.append(legacy.directory(in: root).deletingLastPathComponent())
        }
        for parent in parents {
            pruneEmptyParents(startingAt: parent, root: root, fileManager: fileManager)
        }
    }

    /// Recovers a crash or process kill inside the publish window. Staging is
    /// always disposable. If the active directory is absent, backups are tried
    /// newest-first but only a byte-verified current-or-legacy generation is
    /// restored. Remaining backups are deleted only after that restored active
    /// tree verifies again; when nothing verifies, every backup is preserved.
    static func recoverTransactions(
        for pin: CohereModelPin,
        legacy: CohereModelPin? = nil,
        root: URL = modelRoot
    ) {
        let fileManager = FileManager.default
        let active = pin.directory(in: root)
        let parent = active.deletingLastPathComponent()
        guard isInsideManagedRoot(active, root: root),
              let entries = try? fileManager.contentsOfDirectory(atPath: parent.path)
        else { return }

        let leaf = active.lastPathComponent
        for entry in entries where entry.hasPrefix("\(leaf).staging-") {
            removeIfInsideManagedRoot(parent.appendingPathComponent(entry, isDirectory: true), root: root)
        }

        let backups = transactionEntries(entries, parent: parent, leaf: leaf, label: "old")
            .sorted { lhs, rhs in
                if modificationDate(lhs) == modificationDate(rhs) {
                    return lhs.lastPathComponent > rhs.lastPathComponent
                }
                return modificationDate(lhs) > modificationDate(rhs)
            }
        if directoryExists(active, fileManager: fileManager) {
            guard !backups.isEmpty else { return }
            // Only a verified active install makes backups disposable. If the
            // active tree is corrupt, ambiguous or unrecognized, preserve the
            // backup: it may be the last copy of the user's working model.
            guard verifyAnyManifest(in: active, current: pin, legacy: legacy) else { return }
            for backup in backups where fileManager.fileExists(atPath: backup.path) {
                removeIfInsideManagedRoot(backup, root: root)
            }
            return
        }
        if fileManager.fileExists(atPath: active.path) {
            // A non-directory at the active location is ambiguous user state;
            // never delete it or destroy backups around it.
            return
        }
        for backup in backups {
            guard verifyAnyManifest(in: backup, current: pin, legacy: legacy) else { continue }
            do {
                try fileManager.moveItem(at: backup, to: active)
            } catch {
                // A failed restore must never turn into deletion: the backup is
                // the only remaining copy of the previously working model.
                return
            }
            guard verifyAnyManifest(in: active, current: pin, legacy: legacy) else {
                try? fileManager.moveItem(at: active, to: backup)
                return
            }
            for remaining in backups where remaining != backup && fileManager.fileExists(atPath: remaining.path) {
                removeIfInsideManagedRoot(remaining, root: root)
            }
            return
        }
    }

    private static func removeTransactionArtifacts(for pin: CohereModelPin, root: URL) {
        let fileManager = FileManager.default
        let active = pin.directory(in: root)
        let parent = active.deletingLastPathComponent()
        guard isInsideManagedRoot(active, root: root),
              let entries = try? fileManager.contentsOfDirectory(atPath: parent.path)
        else { return }
        let leaf = active.lastPathComponent
        for entry in entries
        where entry.hasPrefix("\(leaf).staging-") || entry.hasPrefix("\(leaf).old-") {
            removeIfInsideManagedRoot(parent.appendingPathComponent(entry, isDirectory: true), root: root)
        }
    }

    private static func directoryExists(_ url: URL, fileManager: FileManager) -> Bool {
        var isDirectory = ObjCBool(false)
        return fileManager.fileExists(atPath: url.path, isDirectory: &isDirectory) && isDirectory.boolValue
    }

    private static func transactionEntries(_ entries: [String], parent: URL, leaf: String, label: String) -> [URL] {
        entries.compactMap { entry in
            guard entry.hasPrefix("\(leaf).\(label)-") else { return nil }
            return parent.appendingPathComponent(entry, isDirectory: true)
        }
    }

    private static func modificationDate(_ url: URL) -> Date {
        (try? url.resourceValues(forKeys: [.contentModificationDateKey]))?.contentModificationDate ?? .distantPast
    }

    private static func publish(staging: URL, pin: CohereModelPin, root: URL) throws {
        let fileManager = FileManager.default
        let active = pin.directory(in: root)
        guard isInsideManagedRoot(staging, root: root), isInsideManagedRoot(active, root: root) else {
            throw CohereStoreError.installFailed
        }
        let backup = uniqueSibling(of: active, label: "old")
        var movedActiveAside = false
        do {
            if fileManager.fileExists(atPath: active.path) {
                try fileManager.moveItem(at: active, to: backup)
                movedActiveAside = true
            }
            do {
                try fileManager.moveItem(at: staging, to: active)
            } catch {
                if movedActiveAside, !fileManager.fileExists(atPath: active.path) {
                    try? fileManager.moveItem(at: backup, to: active)
                }
                throw CohereStoreError.installFailed
            }
            if fileManager.fileExists(atPath: backup.path) {
                removeIfInsideManagedRoot(backup, root: root)
            }
        } catch let error as CohereStoreError {
            throw error
        } catch {
            throw CohereStoreError.installFailed
        }
    }

    private static func ensureDiskSpace(for pin: CohereModelPin, root: URL) throws {
        let metadataHeadroom: UInt64 = 64 << 20
        let required = pin.totalBytes + metadataHeadroom
        guard let values = try? root.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey]),
              let available = values.volumeAvailableCapacityForImportantUsage,
              available >= 0
        else { return }
        guard UInt64(available) >= required else {
            throw CohereStoreError.insufficientDiskSpace
        }
    }

    private static func fileMatches(_ url: URL, pinned: CoherePinnedFile) -> Bool {
        guard let handle = try? FileHandle(forReadingFrom: url) else { return false }
        defer { try? handle.close() }
        guard let size = try? handle.seekToEnd(), size == pinned.size else { return false }
        try? handle.seek(toOffset: 0)
        return sha256Hex(handle: handle) == pinned.sha256
    }

    private static func sha256Hex(handle: FileHandle) -> String? {
        var hasher = SHA256()
        while true {
            let chunk: Data?
            do {
                chunk = try handle.read(upToCount: 4 << 20)
            } catch {
                return nil
            }
            guard let chunk, !chunk.isEmpty else { break }
            hasher.update(data: chunk)
        }
        return hasher.finalize().map { String(format: "%02x", $0) }.joined()
    }

    private static func uniqueSibling(of url: URL, label: String) -> URL {
        url.deletingLastPathComponent()
            .appendingPathComponent("\(url.lastPathComponent).\(label)-\(UUID().uuidString.lowercased())", isDirectory: true)
    }

    private static func pruneEmptyParents(startingAt start: URL, root: URL, fileManager: FileManager) {
        let rootPath = normalizedPath(root)
        var parent = start.standardizedFileURL
        while normalizedPath(parent).hasPrefix(rootPath + "/"),
              (try? fileManager.contentsOfDirectory(atPath: parent.path).isEmpty) == true
        {
            try? fileManager.removeItem(at: parent)
            parent = parent.deletingLastPathComponent()
        }
    }

    private static func removeIfInsideManagedRoot(_ url: URL, root: URL) {
        guard isInsideManagedRoot(url, root: root) else { return }
        try? FileManager.default.removeItem(at: url)
    }

    private static func isInsideManagedRoot(_ url: URL, root: URL) -> Bool {
        normalizedPath(url).hasPrefix(normalizedPath(root) + "/")
    }

    private static func normalizedPath(_ url: URL) -> String {
        url.standardizedFileURL.resolvingSymlinksInPath().path
    }

}
