pub struct Artifact {
    pub bytes: usize,
    pub sha256: &'static str,
}

pub struct ModelPins {
    pub name: &'static str,
    pub revision: &'static str,
    pub source_txt: &'static str,
    pub f32: Artifact,
    pub rowq8: Artifact,
    pub compact_w7: Artifact,
    pub compact_w7_table_sha256: &'static str,
    pub(crate) compact_w7_metadata_bytes: usize,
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
    f32: Artifact {
        bytes: 2_509_144_992,
        sha256: "3cace5a1c52bbe7316f0ebdc5bdd91261d6f42970a55dc618198d8ea2866269d",
    },
    rowq8: Artifact {
        bytes: 906_320_672,
        sha256: "c909799d578c3840bf2ec160bde26641a658d912e80ece2f85d6bb25b8b7dd93",
    },
    compact_w7: Artifact {
        bytes: 683_503_278,
        sha256: "b40944502cb3c16589681aa0743f73cce8195da042cf60de7c560aaf9fcf4148",
    },
    compact_w7_table_sha256: "f65106c5afab4e94c233a93280256565b5d218a5d54b1efdb08eca4ed5a4d06e",
    compact_w7_metadata_bytes: 670_654,
};

// PENDING REVIEW: first-generation Parakeet Ultra identities, reproduced twice; awaiting review confirmation.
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
    f32: Artifact {
        bytes: 2_509_145_184,
        sha256: "845f8edafe1a1f7e8bd2837f0366da1a536c8e4dee7f3b4ba73b2693bb030f8c",
    },
    rowq8: Artifact {
        bytes: 906_320_864,
        sha256: "5115e4dd680cc9a1ab40da611215cb07b7e0a4b746b52fa32ae94b71f949f48e",
    },
    compact_w7: Artifact {
        bytes: 683_503_489,
        sha256: "5c29b7ab6ea1a0a9843484002d738d33a5ce27e85d10c96b1715be8dfb3cb00e",
    },
    compact_w7_table_sha256: "3283545133b11b47a951bbe31ddc13b62cbfc682d02b530090999346adf614e0",
    compact_w7_metadata_bytes: 670_865,
};

pub const MODELS: [&ModelPins; 2] = [&PARAKEET_V3, &PARAKEET_ULTRA];

pub(crate) fn by_source(source_txt: &[u8]) -> Option<&'static ModelPins> {
    MODELS
        .into_iter()
        .find(|model| model.source_txt.as_bytes() == source_txt)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NEMO_ORACLE: &str =
        "archive_nemo=2.3.0rc5\noracle_nemo=2.4.0\noracle_revision=2381f42f6979449b5b99538f8f80135831009b51\n";

    #[test]
    fn model_pins_are_distinct_and_name_their_source() {
        assert!(NEMO_ORACLE.len() < PARAKEET_V3.source_txt.len());
        for model in MODELS {
            assert!(model.source_txt.ends_with(NEMO_ORACLE));
            assert!(model
                .source_txt
                .contains(&format!("revision={}\n", model.revision)));
            assert_eq!(
                by_source(model.source_txt.as_bytes()).unwrap().name,
                model.name
            );
        }
        assert_eq!(PARAKEET_V3.source_txt.len(), 282);
        assert!(PARAKEET_ULTRA
            .source_txt
            .contains(&format!("base_revision={}\n", PARAKEET_V3.revision)));
        for (a, b) in [
            (PARAKEET_V3.f32.sha256, PARAKEET_ULTRA.f32.sha256),
            (PARAKEET_V3.rowq8.sha256, PARAKEET_ULTRA.rowq8.sha256),
            (
                PARAKEET_V3.compact_w7.sha256,
                PARAKEET_ULTRA.compact_w7.sha256,
            ),
            (
                PARAKEET_V3.compact_w7_table_sha256,
                PARAKEET_ULTRA.compact_w7_table_sha256,
            ),
        ] {
            assert_ne!(a, b);
        }
        assert!(by_source(b"NVIDIA parakeet-tdt-0.6b-v3\n").is_none());
    }
}
