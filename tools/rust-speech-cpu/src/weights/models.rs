use super::compact;

pub struct Artifact {
    pub bytes: usize,
    pub sha256: &'static str,
}

pub struct ModelPins {
    pub name: &'static str,
    pub revision: &'static str,
    pub source_txt: &'static str,
    pub compact_w7: Artifact,
    pub compact_w7_table_sha256: &'static str,
    pub compact_w7_metadata_bytes: usize,
}

pub const PARAKEET_V3: ModelPins = ModelPins {
    name: "parakeet-v3",
    revision: "541d1f99c6b0c3cd0b11a95167540bb8edefd82b",
    source_txt: concat!(
        "NVIDIA parakeet-tdt-0.6b-v3\n",
        "revision=541d1f99c6b0c3cd0b11a95167540bb8edefd82b\n",
        "sha256=3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d\n",
        "bytes=2509332480\nlicense=CC-BY-4.0\n",
        "archive_nemo=2.3.0rc5\noracle_nemo=2.4.0\noracle_revision=2381f42f6979449b5b99538f8f80135831009b51\n",
    ),
    compact_w7: Artifact {
        bytes: compact::COMPACT_W7_BYTES,
        sha256: compact::COMPACT_W7_SHA,
    },
    compact_w7_table_sha256: compact::COMPACT_W7_TABLE_SHA,
    compact_w7_metadata_bytes: compact::METADATA_BYTES,
};

// First-generation Parakeet Ultra identities, reproduced twice and reviewed on
// the research branch b9/own-runtime-ultra (8c1b110a).
pub const PARAKEET_ULTRA: ModelPins = ModelPins {
    name: "parakeet-ultra",
    revision: "73175eb7aeb0d82f1e2a6b53b3aabc10a90bcd0b",
    source_txt: concat!(
        "Moondream parakeet-ultra\n",
        "revision=73175eb7aeb0d82f1e2a6b53b3aabc10a90bcd0b\n",
        "sha256=4367fbaefd6d2fb0569540dc57e643e4318ec9f26a488bd383e5e6df0aa0b0e2\n",
        "bytes=2509322240\nlicense=CC-BY-4.0\n",
        "base=NVIDIA parakeet-tdt-0.6b-v3\n",
        "base_revision=541d1f99c6b0c3cd0b11a95167540bb8edefd82b\n",
        "base_sha256=3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d\n",
        "archive=v3_members_with_ultra_model_weights_ckpt\n",
        "archive_nemo=2.3.0rc5\noracle_nemo=2.4.0\noracle_revision=2381f42f6979449b5b99538f8f80135831009b51\n",
    ),
    compact_w7: Artifact {
        bytes: 683_503_489,
        sha256: "5c29b7ab6ea1a0a9843484002d738d33a5ce27e85d10c96b1715be8dfb3cb00e",
    },
    compact_w7_table_sha256: "3283545133b11b47a951bbe31ddc13b62cbfc682d02b530090999346adf614e0",
    compact_w7_metadata_bytes: 670_865,
};

pub const MODELS: [&ModelPins; 2] = [&PARAKEET_V3, &PARAKEET_ULTRA];

pub(crate) fn by_compact_w7(bytes: usize, sha256: &str) -> Option<&'static ModelPins> {
    MODELS
        .into_iter()
        .find(|model| model.compact_w7.bytes == bytes && model.compact_w7.sha256 == sha256)
}
