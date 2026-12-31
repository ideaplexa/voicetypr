//! Exact mobile manifest. All sizes and digests describe the compressed files.
use serde::Deserialize;
use std::sync::LazyLock;

#[derive(Deserialize)]
pub struct Asset {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub languages: Vec<String>,
    pub file: String,
    pub url: String,
    #[serde(rename = "sizeBytes")]
    pub size: u64,
    pub sha256: String,
}
#[derive(Deserialize)]
pub struct Shared {
    pub silero_vad: Asset,
    pub tinylid: Asset,
}
#[derive(Deserialize)]
pub struct Catalog {
    pub shared: Shared,
    pub packs: Vec<Asset>,
}
pub static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    serde_json::from_str(include_str!("catalog.json")).expect("embedded TinyASR catalog")
});

pub fn pack(id: &str) -> Result<&'static Asset, &'static str> {
    if (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        if let Some(asset) = CATALOG.packs.iter().find(|p| p.id == id) {
            return Ok(asset);
        }
    }
    Err("Unknown TinyASR language pack")
}
pub fn languages() -> Vec<&'static str> {
    let mut codes: Vec<_> = CATALOG
        .packs
        .iter()
        .flat_map(|p| p.languages.iter().map(String::as_str))
        .collect();
    codes.sort_unstable();
    codes.dedup();
    codes
}
pub fn matching(language: &str, installed: impl Fn(&Asset) -> bool) -> Option<&'static Asset> {
    CATALOG
        .packs
        .iter()
        .filter(|p| p.languages.iter().any(|l| l == language) && installed(p))
        .min_by_key(|p| p.languages.len())
}

/// Extra TinyASR codes must survive saves and startup without changing Whisper's tokenizer.
pub fn speech_code(engine: &str, code: &str) -> &'static str {
    if engine == "tinyasr" {
        match code {
            "auto" => return "auto",
            "ku" => return "ku",
            "ky" => return "ky",
            "or" => return "or",
            _ => {}
        }
    }
    crate::whisper::languages::validate_language(Some(code))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pinned_mobile_catalog() {
        assert_eq!(CATALOG.packs.len(), 38);
        assert_eq!(languages().len(), 73);
        for p in &CATALOG.packs {
            assert!(std::ptr::eq(p, pack(&p.id).unwrap()));
            assert_eq!(p.file, format!("{}.tzf.gz", p.id));
            for code in &p.languages {
                assert_eq!(speech_code("tinyasr", code), code);
            }
        }
        for a in CATALOG
            .packs
            .iter()
            .chain([&CATALOG.shared.silero_vad, &CATALOG.shared.tinylid])
        {
            let revision = "0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239";
            let base = "https://huggingface.co/TelegramMessenger/TinyASR/resolve";
            assert_eq!(a.url, format!("{base}/{revision}/models/{}", a.file));
            assert!(
                a.size > 0
                    && a.sha256.len() == 64
                    && a.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            );
        }
        for invalid in [
            "",
            "../bn",
            "BN",
            "bn.tzf",
            "foo",
            "bn/",
            "bn\n",
            &"a".repeat(65),
        ] {
            assert!(pack(invalid).is_err());
        }
    }
    #[test]
    fn match_only_installed_packs() {
        assert_eq!(matching("bn", |_| true).unwrap().id, "bn");
        assert_eq!(
            matching("bn", |p| p.id != "bn").unwrap().id,
            "gu-bn-pa-si-or-as"
        );
        assert_eq!(matching("de", |_| true).unwrap().id, "fr-de");
        assert!(matching("fr", |p| p.id == "bn").is_none());
    }
}
