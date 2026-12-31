//! Immutable Cohere Core ML generation manifests shared by the macOS catalog
//! cache checks. The Swift sidecar is the authority at load time; these sizes
//! and digests let Rust distinguish a current install from an earlier verified
//! generation without treating either one as missing. Keep this module tree in
//! exact sync with `sidecar/parakeet-swift/Sources/CohereModelStore.swift`.

mod full;
mod nano;
mod nano_legacy;

pub(crate) use full::{COHERE_FULL_F16_PIN, COHERE_FULL_Q8_PIN};
pub(crate) use nano::{COHERE_NANO_F16_PIN, COHERE_NANO_Q8_PIN};
pub(crate) use nano_legacy::{COHERE_NANO_F16_LEGACY_PIN, COHERE_NANO_Q8_LEGACY_PIN};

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn parse_swift_pin(source: &str, name: &str) -> (String, BTreeMap<String, (u64, String)>) {
        let header = format!("static let {name} = CohereModelPin(");
        let start = source
            .find(&header)
            .unwrap_or_else(|| panic!("missing Swift pin {name}"));
        let body = &source[start..];
        let end = body
            .find("\n    )")
            .unwrap_or_else(|| panic!("unterminated Swift pin {name}"));
        let block = &body[..end];

        let mut revision = None;
        let mut files = BTreeMap::new();
        for line in block.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("revision: \"") {
                revision = rest.split('"').next().map(str::to_owned);
            } else if trimmed.starts_with('"') && trimmed.contains("CoherePinnedFile(") {
                let mut parts = trimmed.split('"');
                let _ = parts.next();
                let filename = parts.next().expect("pinned filename").to_owned();
                let size_start = trimmed.find("size: ").expect("pinned size") + "size: ".len();
                let size_str = trimmed[size_start..]
                    .split(',')
                    .next()
                    .expect("size value")
                    .trim();
                let size: u64 = size_str.parse().expect("u64 size");
                let sha_start =
                    trimmed.find("sha256: \"").expect("pinned sha256") + "sha256: \"".len();
                let sha256 = trimmed[sha_start..]
                    .split('"')
                    .next()
                    .expect("sha256 value")
                    .to_owned();
                let prev = files.insert(filename.clone(), (size, sha256));
                assert!(
                    prev.is_none(),
                    "duplicate Swift pin entry {name}/{filename}"
                );
            }
        }
        (
            revision.unwrap_or_else(|| panic!("missing revision in Swift pin {name}")),
            files,
        )
    }

    #[test]
    fn rust_cohere_pins_match_swift_sidecar_byte_for_byte() {
        let swift = include_str!("../../../sidecar/parakeet-swift/Sources/CohereModelStore.swift");
        for (swift_name, rust_pin) in [
            ("nanoQ8", COHERE_NANO_Q8_PIN),
            ("nanoF16", COHERE_NANO_F16_PIN),
            ("nanoQ8Legacy", COHERE_NANO_Q8_LEGACY_PIN),
            ("nanoF16Legacy", COHERE_NANO_F16_LEGACY_PIN),
            ("full8bit", COHERE_FULL_Q8_PIN),
            ("fullF16", COHERE_FULL_F16_PIN),
        ] {
            let (swift_rev, swift_files) = parse_swift_pin(swift, swift_name);
            assert_eq!(rust_pin.revision, swift_rev, "{swift_name} revision");
            let mut rust_files = BTreeMap::new();
            for file in rust_pin.files {
                let prev = rust_files.insert(
                    file.filename.to_owned(),
                    (file.size, file.sha256.to_owned()),
                );
                assert!(
                    prev.is_none(),
                    "duplicate Rust pin entry {swift_name}/{}",
                    file.filename
                );
            }
            assert_eq!(rust_files, swift_files, "{swift_name} manifest files");
        }
    }
}
