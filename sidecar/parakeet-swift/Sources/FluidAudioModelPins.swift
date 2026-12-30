import FluidAudio
import Foundation

/// Immutable Hugging Face revisions and SHA-256 manifests for all non-Cohere
/// FluidAudio Core ML models used by the macOS Parakeet sidecar (SEC-08).
///
/// Every model is pinned in `ModelRegistry.revisionOverrides` before download
/// and verified with `PinnedModelFiles.verify` before Core ML opens any bundle.
enum FluidAudioModelPins {
    static let v2Revision = "ee09c569f73759e6d44c9bd16766f477b2b36d39"
    static let v2Files: [String: String] = [
        "Decoder.mlmodelc/analytics/coremldata.bin": "46de1a6fe2e49d19a2125bc91acf020df7f2aea84ba821532aade8427a440b05",
        "Decoder.mlmodelc/coremldata.bin": "d200ca07694a347f6d02a3886a062ae839831e094e443222f2e48a14945966a8",
        "Decoder.mlmodelc/metadata.json": "90a279b822496316458febc0ce761ab05954fadd9d66aa97bea077a35fc8f2b2",
        "Decoder.mlmodelc/model.mil": "7b95a5a6b672c652000348a67b6d4d92bb8e176b978c6666fe73c28a4d7ec579",
        "Decoder.mlmodelc/weights/weight.bin": "27d26890221d82322c1092fd99d7b40578e435d5cf4b83c887c42603caf97aba",
        "Encoder.mlmodelc/analytics/coremldata.bin": "42e638870d73f26b332918a3496ce36793fbb413a81cbd3d16ba01328637a105",
        "Encoder.mlmodelc/coremldata.bin": "4def7aa848599ad0e17a8b9a982edcdbf33cf92e1f4b798de32e2ca0bc74b030",
        "Encoder.mlmodelc/metadata.json": "58222fbc48c13c49d9715567803cd50cb9c23e4360462e0f8ffcea59a2c73c63",
        "Encoder.mlmodelc/model.mil": "ed7b19156ca29fa7dfd6891deb9fda4b0e8893f68597c985d135736546a43808",
        "Encoder.mlmodelc/weights/weight.bin": "4adc7ad44f9d05e1bffeb2b06d3bb02861a5c7602dff63a6b494aed3bf8a6c3e",
        "JointDecision.mlmodelc/analytics/coremldata.bin": "f1183ba213bb94a918c8d2cad19ab045320618f97f6ca662245b3936d7b090f7",
        "JointDecision.mlmodelc/coremldata.bin": "e2c6752f1c8cf2d3f6f26ec93195c9bfa759ad59edf9f806696a138154f96f11",
        "JointDecision.mlmodelc/metadata.json": "ba8d309417b9acd4a175fdb15687de6a941db2f5b06666a60e7cf3cc8e2d3c3c",
        "JointDecision.mlmodelc/model.mil": "93bf82042235127cb81ab537dcae47a1c2e7e242ce4ffdaf772981b45eedc4f0",
        "JointDecision.mlmodelc/weights/weight.bin": "ca22a65903a05e64137677da608077578a8606090a598abf4875fa6199aaa19d",
        "Preprocessor.mlmodelc/analytics/coremldata.bin": "03ab3c1327a054c54c07a40325db967ec574f2c91dcc8192bfa44aa561bcf2d8",
        "Preprocessor.mlmodelc/coremldata.bin": "d88ea1fc349459c9e100d6a96688c5b29a1f0d865f544be103001724b986b6d6",
        "Preprocessor.mlmodelc/metadata.json": "fb16c581ff5e1b962e7cb2181ed892cd32f9f84c12b6e80ff3e089f28e35bcbb",
        "Preprocessor.mlmodelc/model.mil": "3e06d16fd061294c8a75be68c43a3b1ed1f593d4a9c35249e9cdbccadc59721e",
        "Preprocessor.mlmodelc/weights/weight.bin": "a5f7df6c7f47147ae9486fe18cc7792f9a44d093ec3c6a11e91ef2dc363c48dc",
        "parakeet_vocab.json": "57019fe3c745772ca83a1b048a4bb951cd51329504ea33d4d83316b96e279a97",
    ]

    static let v3Revision = "7dd20fe6b1797d35f5e3307e8b1732d9a178edfe"
    static let v3Files: [String: String] = [
        "Decoder.mlmodelc/analytics/coremldata.bin": "4238c4e81ecd0dc94bd7dfbb60f7e2cc824107c1ffe0387b8607b72833dba350",
        "Decoder.mlmodelc/coremldata.bin": "18647af085d87bd8f3121c8a9b4d4564c1ede038dab63d295b4e745cf2d7fb99",
        "Decoder.mlmodelc/metadata.json": "a39e93cd8371b8ded92635c7804fcd0590f0d1dd9415c6d19a0484be073077d9",
        "Decoder.mlmodelc/model.mil": "ef2a0a281695398a62fde86ac269c68f73d5b578d7ed3b31f2ba91a2d1ea1f35",
        "Decoder.mlmodelc/weights/weight.bin": "48adf0f0d47c406c8253d4f7fef967436a39da14f5a65e66d5a4b407be355d41",
        "Encoder.mlmodelc/analytics/coremldata.bin": "42e638870d73f26b332918a3496ce36793fbb413a81cbd3d16ba01328637a105",
        "Encoder.mlmodelc/coremldata.bin": "d48034a167a82e88fc3df64f60af963ab3983538271175b8319e7d5720a0fb86",
        "Encoder.mlmodelc/metadata.json": "da24da9cca943fb29d7fa8e376d57fca7cb3aa08ca51b956b0b0e56813f087e9",
        "Encoder.mlmodelc/model.mil": "ed7b19156ca29fa7dfd6891deb9fda4b0e8893f68597c985d135736546a43808",
        "Encoder.mlmodelc/weights/weight.bin": "e2020f323703477a5b21d7c2d282c403e371afb5962e79877e3033e73ba6f421",
        "JointDecisionv3.mlmodelc/analytics/coremldata.bin": "26def4bf73dd56d29dee21c8ef97cb8969e62f6120ed1adc91e46828e2737b6c",
        "JointDecisionv3.mlmodelc/coremldata.bin": "f5fc08b741400f0088492c9e839418b1e18522f19cba28d361dd030c5f398342",
        "JointDecisionv3.mlmodelc/metadata.json": "d9307211b9a37e0f0ac260c7660b1571a3de25841035cfdf9b58fd40425f890f",
        "JointDecisionv3.mlmodelc/model.mil": "be60732943389a047175111a83f8839f3eb39d4803adafa828a0871b2f39818d",
        "JointDecisionv3.mlmodelc/weights/weight.bin": "4e0e63d840032f7f07ddb1d64446051166281e5491bf22da8a945c41f6eedb3e",
        "Preprocessor.mlmodelc/analytics/coremldata.bin": "c9beeb989c8d66f8be11df59bc6df277ec76cee404f6865b46243835ef562f6d",
        "Preprocessor.mlmodelc/coremldata.bin": "dbde3f2300842c1fd51ef3ff948a0bcffe65ffd2dca10707f2509f32c1d65b1d",
        "Preprocessor.mlmodelc/metadata.json": "2a98699e22d279dd37fa1d238aeb1c6db1df0d6fad687775324157689d8f3acf",
        "Preprocessor.mlmodelc/model.mil": "4b8518a956450fec57f06c2a21bdffc26973f7f1fa6842fb38fe917f896b6b93",
        "Preprocessor.mlmodelc/weights/weight.bin": "129b76e3aeafa8afa3ea76d995b964b145fe83700d579f6ff42c4c38fa0968ea",
        "parakeet_vocab.json": "7ec60e05f1b24480736ec0eed40900f4626bce1fa9a60fd700ec7e2a59198735",
    ]

    static let unified640Revision = "d32e972dd4315f1dc3f6be28fb2aab0ab3e80358"
    static let unified640Files: [String: String] = [
        "config.json": "6cbe6c76445410c5c6debf3d44c8c3b75e9966bf09bba5cd138c2378c62120f6",
        "metadata.json": "2b26a96b76fe1f7a04d3e867f50c75d6ce5dd1650d0dbcd4c35b591b22305f0e",
        "parakeet_unified_decoder.mlmodelc/analytics/coremldata.bin": "9ae70f6559989f88b856b326e59315798f9f0d08207a19fcc2dd3287a30088a5",
        "parakeet_unified_decoder.mlmodelc/coremldata.bin": "ce99c4488840fc463d59f8d4d6d2a9e8ceae8138ead51e3c265dde4d2ba4a0e9",
        "parakeet_unified_decoder.mlmodelc/model.mil": "6e60965b89c93943aa2be2d991c2461108145851fde05e1d048223a32d4cb20d",
        "parakeet_unified_decoder.mlmodelc/weights/weight.bin": "96f990461a5986d5e7309ad1a0f36084fbf0f4b28aec35948f8b8d0dcbf8599e",
        "parakeet_unified_encoder_streaming_70_7_1_int8.mlmodelc/analytics/coremldata.bin": "532a29eef8fb961a6670b82912bcfba6c5969de5f2a444192df917ba6f68ba24",
        "parakeet_unified_encoder_streaming_70_7_1_int8.mlmodelc/coremldata.bin": "aebf6dec20848b9d6412e8a6643925479159314fcbee15ea0363350ce9fe732b",
        "parakeet_unified_encoder_streaming_70_7_1_int8.mlmodelc/model.mil": "6a26ecda0a7c19e0caec5640ac3c49c2111496e63230ec9e146f391f10f456e8",
        "parakeet_unified_encoder_streaming_70_7_1_int8.mlmodelc/weights/weight.bin": "4d2056957de09ac202ffd17127e32acfe7e8c381978bf727400de64f88c7c4ff",
        "parakeet_unified_joint_decision_single_step.mlmodelc/analytics/coremldata.bin": "163877ad14af97ec4107cd854fd1c6d336ee5d40ad25a657cc764fb763f452f5",
        "parakeet_unified_joint_decision_single_step.mlmodelc/coremldata.bin": "68a081570a48b52ec9379e153bd56748a5408a50be16767601563f231eaeff03",
        "parakeet_unified_joint_decision_single_step.mlmodelc/model.mil": "03c21096090bcd0b71c896c5ae0eb815db31a91c6676f572a7868eee4299abe3",
        "parakeet_unified_joint_decision_single_step.mlmodelc/weights/weight.bin": "06831afa6d1beb0c0b10350ebf7886bc37638e951d14e738d7e06fbd2a05012f",
        "vocab.json": "e1a7bff4f5df133c0f4ad47b8e43c96f6bf1865d99126a4c4725ef51d0108bec",
    ]

    static let nemotronMultilingual1120Revision = "a70b9d1c33594f1f4cf3f4eca9b4a0a8f44a9f59"
    static let nemotronMultilingual1120SharedFiles: [String: String] = [
        "decoder.mlmodelc/analytics/coremldata.bin": "fdb14a08e42b4806a2d1505501586be71e4f04ca9256c719544fd7ed6937e509",
        "decoder.mlmodelc/coremldata.bin": "6d13f9f434a2485bf9bac16e353f0c2ea850ec5a98e44effc33bfe17da8559d5",
        "decoder.mlmodelc/model.mil": "f3ed3e9cac9b70e1b00df48b53868dbd3c4dd8cf158af79ded0d05a96e0bf5dc",
        "decoder.mlmodelc/weights/weight.bin": "dcdeccd4ccf46e2675224f9f030d46c1a89e2bda4abb316e901e1a21f1597f8f",
        "decoder_joint.mlmodelc/analytics/coremldata.bin": "8a8e98a54ed1f16c3d5125816a002b991e167d620beb8fcc557f26d9a1c092f8",
        "decoder_joint.mlmodelc/coremldata.bin": "0cf3b4fe7bc448f822058c9de3e9fdc72f6277fb72f77836535c829ae3058d0a",
        "decoder_joint.mlmodelc/model.mil": "62144df8c1928d571c1df508a576f2d574a6bd6b1f2dba7f3f15cf9605805d6a",
        "decoder_joint.mlmodelc/weights/weight.bin": "01f21eb747fbc53bd0ed7efebea1bf0aa655ebf2816f21d0bb6554c9b7fcfc0b",
        "joint.mlmodelc/analytics/coremldata.bin": "a1a90a7d5f8b86f564a42ab45b42a43eb0bbce6682176916bd94591b28cca447",
        "joint.mlmodelc/coremldata.bin": "15415f76583ac18c78be1a4192aad2023432acd9095baf4862b86e5122cf0958",
        "joint.mlmodelc/model.mil": "521da827005ddcf3fbd439d12f85c34b1273642635b39a87bfbc931131cd3bf6",
        "joint.mlmodelc/weights/weight.bin": "c0ef0a3a6598f962d2aad598dc6850e4428874033419817121e11f1fff4a9cfe",
        "metadata.json": "c76ea7b1d9f0d32f872424bf6ba0cde46a9d05347e1b8595c09cef74180c5f8c",
        "preprocessor.mlmodelc/analytics/coremldata.bin": "265c27d899f10ef55d65912885b59e3420ba752d15009a925a1167db666792da",
        "preprocessor.mlmodelc/coremldata.bin": "3d1aa8c8e7e283e4944af4b0b701db760ed99ef14919d3f989c599b9f63335a2",
        "preprocessor.mlmodelc/model.mil": "12637d7ddfabea2d58e6b7986699c1be7fe970dc589eeac52fcb9ad25ae06ec9",
        "preprocessor.mlmodelc/weights/weight.bin": "297514e2b211d14b0e53cb97193d679bb89ead98d28e578f3f1d049ddbcc36b3",
        "tokenizer.json": "fb70c8fcb6472cda2bdb799b156a8941e72762344a7c636d3b1275f1d53c4a6b",
    ]
    static let nemotronMultilingual1120EncoderV2Files: [String: String] = [
        "encoder_v2.mlmodelc/analytics/coremldata.bin": "5488ed81fa1e370dd5411218d9b0e0562d01ca33c45b9ea1935bab6c8e8dc943",
        "encoder_v2.mlmodelc/coremldata.bin": "93d7f1b6412b965b379f3359e38f9c4330099b5b41f9d30b85bf7286b098a78d",
        "encoder_v2.mlmodelc/model.mil": "c292d3e125751aa8cef27b59f9820a0f2209d1520d5f5eefd1ee1952fd377098",
        "encoder_v2.mlmodelc/weights/weight.bin": "e3dbd37659c7ef51d2dc691afac42fbdd1f04998fa62816ff0f2eebec5cc3d01",
    ]
    static let nemotronMultilingual1120EncoderLegacyFiles: [String: String] = [
        "encoder.mlmodelc/analytics/coremldata.bin": "5488ed81fa1e370dd5411218d9b0e0562d01ca33c45b9ea1935bab6c8e8dc943",
        "encoder.mlmodelc/coremldata.bin": "93d7f1b6412b965b379f3359e38f9c4330099b5b41f9d30b85bf7286b098a78d",
        "encoder.mlmodelc/model.mil": "a6341253a353e57d546060d5a2add769229be06781200216be866d6cdecb382a",
        "encoder.mlmodelc/weights/weight.bin": "e3dbd37659c7ef51d2dc691afac42fbdd1f04998fa62816ff0f2eebec5cc3d01",
    ]

    static let ctc110mRevision = "accdafd8cf8a2ff1cabe3c11e54416b405d409aa"
    static let ctc110mFiles: [String: String] = [
        "AudioEncoder.mlmodelc/analytics/coremldata.bin": "8906c823e9bb3bf6b16d9f0308f98cd70573526333ad85dd767dc3f9ae6b25fa",
        "AudioEncoder.mlmodelc/coremldata.bin": "a88b002b58193b4c31211754cdfdf220a85f9651dc61caf336ab84400cbc191a",
        "AudioEncoder.mlmodelc/metadata.json": "4f288bfe5cbe867ef1e592cdae33578b2fe59ada69182fc12209879558f985c2",
        "AudioEncoder.mlmodelc/model.mil": "2f84ef93a69115e55f3b5d8ce695b3c937de1833d4d229620634fae967cd587e",
        "AudioEncoder.mlmodelc/weights/weight.bin": "af0734b4a5d7465ad9e8bb170f0c53c5e6b91ebb75a9bdf88d3f59ae4ad6aebd",
        "MelSpectrogram.mlmodelc/analytics/coremldata.bin": "22f2a8cba1de25c984050566b534a1d8caf22a82f9fe6c1c6f3149a0dd7e8ae3",
        "MelSpectrogram.mlmodelc/coremldata.bin": "3a32ec67c76aa0aa2faef518413c311493e89aeb7fa11289fa4b8653ab8a160c",
        "MelSpectrogram.mlmodelc/metadata.json": "5e11d21a65c02bcfc37db43e941978e5d60d59e0efeadfda08e41f33b4f835d3",
        "MelSpectrogram.mlmodelc/model.mil": "0a7cb5693b39667295218bac5c7c09053f6bcd4b32699a83d06ac35d14ac6b79",
        "MelSpectrogram.mlmodelc/weights/weight.bin": "0a89c055bfde9022029d3cc59a23e949385e063974460d8eaec3a7614c3eaaa8",
        "tokenizer.json": "9f7c517c0bf644b1b690ab037bab4d4c53aecd38e047e7154d011013ab9160db",
        "vocab.json": "319d386eead79aadc80df9c3ecc8340d1a727efb7c02a8847eb940380dd61e1f",
    ]

    static let eouRevision = "40a23f4c0b333aa17ad8c0f2ea47ec2347f2f355"
    static let eouRemoteRepoPath = "FluidInference/parakeet-realtime-eou-120m-coreml"
    static let eou160Files: [String: String] = [
        "decoder.mlmodelc/analytics/coremldata.bin": "3996975a8cbc1949159c55605b3132b39b2484f51acbd55d796d93c70de02b49",
        "decoder.mlmodelc/coremldata.bin": "c3ccbff963d8cf07e2be2bd56ea3384a89ea49628922c6bd95ff62e2ae57dc34",
        "decoder.mlmodelc/metadata.json": "0977480649f2756894b0acfe2fdf4231a991f25e3fe02562bfb71b65ca944575",
        "decoder.mlmodelc/model.mil": "b7c084a35bdbc887d69d6226cd533e2c11b2792c37d7352cf878f9f6f3c13555",
        "decoder.mlmodelc/weights/weight.bin": "0b4cacecdcd9df79ab1e56de67230baf5a8664d2afe0bb8f3408eefa972cb2f4",
        "joint_decision.mlmodelc/analytics/coremldata.bin": "5bca32ad130dcad6605cc00044c752aa5b45ef57d14c17f2d1a2fa49d6cf55b5",
        "joint_decision.mlmodelc/coremldata.bin": "22d4abc4625b935ee035b5f8ce7cb28d1041b9b01c12173e287bf4b5f5d99625",
        "joint_decision.mlmodelc/metadata.json": "e970ae87137730020690d24d971813db3633bbdfed602d43b6a9c84deced6dc8",
        "joint_decision.mlmodelc/model.mil": "45e8590bc87e34c162b547e43a4f60e64db15b017f48395d7835a6867884804f",
        "joint_decision.mlmodelc/weights/weight.bin": "7039b2010a269153f5a96edf28637f921a86ef8822f248f2d6712f7a6bce84b4",
        "streaming_encoder.mlmodelc/analytics/coremldata.bin": "a981b257db79b4f86e6fa06a92562160a0ae71554746c24af24d8634b85f0356",
        "streaming_encoder.mlmodelc/coremldata.bin": "e762abc60d999bcd10aab985b68191a602f2e8e03165cf08671c60f93936037a",
        "streaming_encoder.mlmodelc/metadata.json": "75be31534cdd91711b08ba3a46046523eb9be9909618cd569cce1ea79e842a95",
        "streaming_encoder.mlmodelc/model.mil": "709f9280eb0bba1fd698cc252275ba802885c2c53cdb60d399277281dac09b5d",
        "streaming_encoder.mlmodelc/weights/weight.bin": "12cd781a4300b52b6687587b7d8e37e0ce5c8ccb1dbea036008275e6abf5070c",
        "vocab.json": "83fd42ad33dae1bd3ceee6c0bb6c625f314cf0b2dc8430be441ac1e2643d5c36",
    ]
    static let eou320Files: [String: String] = [
        "decoder.mlmodelc/analytics/coremldata.bin": "3996975a8cbc1949159c55605b3132b39b2484f51acbd55d796d93c70de02b49",
        "decoder.mlmodelc/coremldata.bin": "c3ccbff963d8cf07e2be2bd56ea3384a89ea49628922c6bd95ff62e2ae57dc34",
        "decoder.mlmodelc/metadata.json": "0977480649f2756894b0acfe2fdf4231a991f25e3fe02562bfb71b65ca944575",
        "decoder.mlmodelc/model.mil": "b7c084a35bdbc887d69d6226cd533e2c11b2792c37d7352cf878f9f6f3c13555",
        "decoder.mlmodelc/weights/weight.bin": "0b4cacecdcd9df79ab1e56de67230baf5a8664d2afe0bb8f3408eefa972cb2f4",
        "joint_decision.mlmodelc/analytics/coremldata.bin": "5bca32ad130dcad6605cc00044c752aa5b45ef57d14c17f2d1a2fa49d6cf55b5",
        "joint_decision.mlmodelc/coremldata.bin": "22d4abc4625b935ee035b5f8ce7cb28d1041b9b01c12173e287bf4b5f5d99625",
        "joint_decision.mlmodelc/metadata.json": "e970ae87137730020690d24d971813db3633bbdfed602d43b6a9c84deced6dc8",
        "joint_decision.mlmodelc/model.mil": "45e8590bc87e34c162b547e43a4f60e64db15b017f48395d7835a6867884804f",
        "joint_decision.mlmodelc/weights/weight.bin": "7039b2010a269153f5a96edf28637f921a86ef8822f248f2d6712f7a6bce84b4",
        "streaming_encoder.mlmodelc/analytics/coremldata.bin": "ae0a559f8d53c43fe13c5c142b15ca237b97812febde71a36475b7b9612baec5",
        "streaming_encoder.mlmodelc/coremldata.bin": "b57dfe32ed2acb0081f97d7a9e410117005823e3d2d995e21feb9e60775443c3",
        "streaming_encoder.mlmodelc/metadata.json": "3adc7839db0f5d20b19e2dcd1c009bcf935a7edc61d7473c8150be444bd80488",
        "streaming_encoder.mlmodelc/model.mil": "eb9d56d7467ad3a8796ec9098b27fb89197638b31e24ede6dd924807d25086e6",
        "streaming_encoder.mlmodelc/weights/weight.bin": "ff553fcb4f4560cfce1e558e16bb9d856e4b4f6a4c08f800d5c126fce4196822",
        "vocab.json": "83fd42ad33dae1bd3ceee6c0bb6c625f314cf0b2dc8430be441ac1e2643d5c36",
    ]
    static let eou1280Files: [String: String] = [
        "decoder.mlmodelc/analytics/coremldata.bin": "3996975a8cbc1949159c55605b3132b39b2484f51acbd55d796d93c70de02b49",
        "decoder.mlmodelc/coremldata.bin": "c3ccbff963d8cf07e2be2bd56ea3384a89ea49628922c6bd95ff62e2ae57dc34",
        "decoder.mlmodelc/metadata.json": "0977480649f2756894b0acfe2fdf4231a991f25e3fe02562bfb71b65ca944575",
        "decoder.mlmodelc/model.mil": "b7c084a35bdbc887d69d6226cd533e2c11b2792c37d7352cf878f9f6f3c13555",
        "decoder.mlmodelc/weights/weight.bin": "0b4cacecdcd9df79ab1e56de67230baf5a8664d2afe0bb8f3408eefa972cb2f4",
        "joint_decision.mlmodelc/analytics/coremldata.bin": "5bca32ad130dcad6605cc00044c752aa5b45ef57d14c17f2d1a2fa49d6cf55b5",
        "joint_decision.mlmodelc/coremldata.bin": "22d4abc4625b935ee035b5f8ce7cb28d1041b9b01c12173e287bf4b5f5d99625",
        "joint_decision.mlmodelc/metadata.json": "e970ae87137730020690d24d971813db3633bbdfed602d43b6a9c84deced6dc8",
        "joint_decision.mlmodelc/model.mil": "45e8590bc87e34c162b547e43a4f60e64db15b017f48395d7835a6867884804f",
        "joint_decision.mlmodelc/weights/weight.bin": "7039b2010a269153f5a96edf28637f921a86ef8822f248f2d6712f7a6bce84b4",
        "streaming_encoder.mlmodelc/analytics/coremldata.bin": "d0a3c84022a9d2dc769d38cf8f45e93423e20734d092e3c16db11fbf6dca4004",
        "streaming_encoder.mlmodelc/coremldata.bin": "41ce3f96c3d6b3333796fc4ed82cb0c9b4ea99396b88f8eec3ba24394ba2bb78",
        "streaming_encoder.mlmodelc/metadata.json": "32d0833f71105be72cb95d60861ce6fc133cb7cb674554954a70b9cb85ea1413",
        "streaming_encoder.mlmodelc/model.mil": "f22bdb1cade3771ed80b125d1e941fe836366c1c3390e0bed8f00cdcd3fb4976",
        "streaming_encoder.mlmodelc/weights/weight.bin": "6c71acb590ceb2af449de5c7e3516e76057eaf4589d1f16edba774831db74b17",
        "vocab.json": "83fd42ad33dae1bd3ceee6c0bb6c625f314cf0b2dc8430be441ac1e2643d5c36",
    ]

    static var fluidAudioModelsRoot: URL {
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/Application Support/FluidAudio/Models", isDirectory: true)
    }

    static var eouModelsRoot: URL {
        fluidAudioModelsRoot.appendingPathComponent("parakeet-eou-streaming", isDirectory: true)
    }

    static let v2Pin = PinnedModelFiles.Pin(
        repo: .parakeetV2,
        revision: v2Revision,
        files: v2Files,
        folder: Repo.parakeetV2.folderName,
        subdirectory: "",
        looseFile: nil,
        baseDirectory: fluidAudioModelsRoot
    )

    static let v3Pin = PinnedModelFiles.Pin(
        repo: .parakeetV3,
        revision: v3Revision,
        files: v3Files,
        folder: Repo.parakeetV3.folderName,
        subdirectory: "",
        looseFile: nil,
        baseDirectory: fluidAudioModelsRoot
    )

    static let unified640Pin = PinnedModelFiles.Pin(
        repo: .parakeetUnified,
        revision: unified640Revision,
        files: unified640Files,
        folder: Repo.parakeetUnified.folderName,
        subdirectory: "",
        looseFile: nil,
        baseDirectory: fluidAudioModelsRoot
    )

    static let ctc110mPin = PinnedModelFiles.Pin(
        repo: .parakeetCtc110m,
        revision: ctc110mRevision,
        files: ctc110mFiles,
        folder: Repo.parakeetCtc110m.folderName,
        subdirectory: "",
        looseFile: nil,
        baseDirectory: fluidAudioModelsRoot
    )

    static let eou160Pin = PinnedModelFiles.Pin(
        repo: .parakeetEou160,
        revision: eouRevision,
        files: eou160Files,
        folder: Repo.parakeetEou160.folderName,
        subdirectory: nil,
        looseFile: nil,
        baseDirectory: eouModelsRoot
    )

    static let eou320Pin = PinnedModelFiles.Pin(
        repo: .parakeetEou320,
        revision: eouRevision,
        files: eou320Files,
        folder: Repo.parakeetEou320.folderName,
        subdirectory: nil,
        looseFile: nil,
        baseDirectory: eouModelsRoot
    )

    static let eou1280Pin = PinnedModelFiles.Pin(
        repo: .parakeetEou1280,
        revision: eouRevision,
        files: eou1280Files,
        folder: Repo.parakeetEou1280.folderName,
        subdirectory: nil,
        looseFile: nil,
        baseDirectory: eouModelsRoot
    )

    static func eouPin(chunkMs: Int) -> PinnedModelFiles.Pin? {
        switch chunkMs {
        case 160: return eou160Pin
        case 320: return eou320Pin
        case 1280: return eou1280Pin
        default: return nil
        }
    }

    /// Verifies Nemotron 3.5 Multilingual 1120ms files before Core ML loads them.
    /// FluidAudio 0.18.8 prefers `encoder_v2.mlmodelc` when present and falls
    /// back to legacy `encoder.mlmodelc` for earlier offline caches. If
    /// `encoder_v2.mlmodelc` is present on disk, it MUST pass verification so a
    /// tampered `encoder_v2` can never slip past a valid legacy encoder.
    static func verifyNemotronMultilingual1120(in directory: URL, writeRevisionMarker: Bool = false) -> String? {
        let encoderV2Path = directory.appendingPathComponent("encoder_v2.mlmodelc").path
        let manifest: [String: String]
        if FileManager.default.fileExists(atPath: encoderV2Path) {
            manifest = nemotronMultilingual1120SharedFiles.merging(
                nemotronMultilingual1120EncoderV2Files,
                uniquingKeysWith: { _, new in new }
            )
        } else {
            manifest = nemotronMultilingual1120SharedFiles.merging(
                nemotronMultilingual1120EncoderLegacyFiles,
                uniquingKeysWith: { _, new in new }
            )
        }
        return PinnedModelFiles.verify(
            directory,
            manifest: manifest,
            revision: writeRevisionMarker ? nemotronMultilingual1120Revision : nil
        )
    }

    static func pinRevisions() {
        ModelRegistry.revisionOverrides[Repo.parakeetV2.remotePath] = v2Revision
        ModelRegistry.revisionOverrides[Repo.parakeetV3.remotePath] = v3Revision
        ModelRegistry.revisionOverrides[Repo.parakeetUnified.remotePath] = unified640Revision
        ModelRegistry.revisionOverrides[Repo.nemotronMultilingual.remotePath] = nemotronMultilingual1120Revision
        ModelRegistry.revisionOverrides[Repo.parakeetCtc110m.remotePath] = ctc110mRevision
        ModelRegistry.revisionOverrides[eouRemoteRepoPath] = eouRevision
    }
}
