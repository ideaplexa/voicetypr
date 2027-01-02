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

impl Asset {
    /// Whether this pack's recognizer can also write English (measured: `bn`
    /// 19.2% WER, `hi-mr-ur` 12.8%; `fr-de` 72%, `ar` 99.9%).
    pub fn writes_english(&self) -> bool {
        matches!(self.id.as_str(), "bn" | "hi-mr-ur")
    }
}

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
fn pack_priority(language: &str, pack: &Asset) -> (u8, usize) {
    // For English, prioritize modern TDT + Hybrid-LSTM + EOU `en-ru-uk` (7.86% WER, 177x RTF),
    // then `en-es-it-pt` (RNN-T + EOU), ahead of legacy headless 2-lang `en-fa` / `en-km` (10.49% WER, 75x RTF).
    let tier = match (language, pack.id.as_str()) {
        ("en", "en-ru-uk") => 0,
        ("en", "en-es-it-pt") => 1,
        ("en", _) => 2,
        _ => 0,
    };
    (tier, pack.languages.len())
}

/// Whether the installed pack that serves `language` can also write English.
pub fn writes_english(language: &str, installed: impl Fn(&Asset) -> bool) -> bool {
    matching(language, installed).is_some_and(Asset::writes_english)
}

pub fn matching(language: &str, installed: impl Fn(&Asset) -> bool) -> Option<&'static Asset> {
    CATALOG
        .packs
        .iter()
        .filter(|p| p.languages.iter().any(|l| l == language) && installed(p))
        .min_by_key(|p| pack_priority(language, p))
}

/// Extra TinyASR codes must survive saves and startup without changing Whisper's tokenizer.
/// Automatic ("auto") is a saved choice for every source; each source decides how to honour it.
pub fn speech_code(engine: &str, code: &str) -> &'static str {
    if code == "auto" {
        return "auto";
    }
    if engine == "tinyasr" {
        match code {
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
    fn writes_english_follows_the_installed_pack() {
        assert!(writes_english("bn", |p| p.id == "bn"));
        assert!(!writes_english("bn", |p| p.id == "gu-bn-pa-si-or-as"));
        assert!(writes_english("hi", |p| p.id == "hi-mr-ur"));
        assert!(writes_english("mr", |p| p.id == "hi-mr-ur"));
        assert!(!writes_english("de", |_| true));
        assert!(!writes_english("ar", |_| true));
        assert!(!writes_english("hi", |_| false));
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
    #[test]
    fn english_prioritizes_en_ru_uk_over_legacy_en_fa() {
        // When all packs (or en-ru-uk + en-fa + en-km) are installed, modern TDT+LSTM `en-ru-uk` wins.
        assert_eq!(matching("en", |_| true).unwrap().id, "en-ru-uk");
        assert_eq!(
            matching("en", |p| matches!(
                p.id.as_str(),
                "en-fa" | "en-km" | "en-ru-uk"
            ))
            .unwrap()
            .id,
            "en-ru-uk"
        );
        // When `en-ru-uk` is absent, `en-es-it-pt` (with EOU head) wins over headless `en-fa` / `en-km`.
        assert_eq!(
            matching("en", |p| p.id != "en-ru-uk").unwrap().id,
            "en-es-it-pt"
        );
        // When only `en-fa` is installed, it still resolves cleanly.
        assert_eq!(matching("en", |p| p.id == "en-fa").unwrap().id, "en-fa");
    }
}
