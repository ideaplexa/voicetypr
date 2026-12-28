//! Deterministic entity IDs, so devices migrating the same local entry converge
//! on one record.
//!
//! `id = <prefix> "_" hex32(FNV-1a-128(encoded parts))`, where each UTF-8 part
//! is encoded as `<byte length> ":" <bytes>`. Text parts are trimmed, NFC
//! normalized and lowercased. Changing any rule here splits existing records.

use unicode_normalization::UnicodeNormalization;

use crate::app_rules::{canonical_app_identity, AppFormattingRule};
use crate::browser_site::normalize_domain_target;
use crate::languages::{normalize_language_scope, supported_language_base};
use crate::library_terms::{CustomWord, TermScope, TextReplacementRule};
use crate::snippets::{comparison_text, Snippet};

const FNV_OFFSET: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
const FNV_PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

fn id(prefix: &str, parts: &[&str]) -> String {
    let mut hash = FNV_OFFSET;
    for part in parts {
        let length = format!("{}:", part.len());
        for byte in length.bytes().chain(part.bytes()) {
            hash = (hash ^ u128::from(byte)).wrapping_mul(FNV_PRIME);
        }
    }
    format!("{prefix}_{hash:032x}")
}

fn fold(value: &str) -> String {
    value
        .trim()
        .nfc()
        .collect::<String>()
        .to_lowercase()
        .nfc()
        .collect()
}

/// The language scope and the text folded under it (Turkic dotted/dotless I).
fn scoped(text: &str, language: Option<&str>) -> (String, String) {
    let language = normalize_language_scope(language).unwrap_or_default();
    let turkic = matches!(
        supported_language_base(&language).as_deref(),
        Some("tr" | "az")
    );
    let text = fold(&comparison_text(text.trim(), turkic));
    (language, text)
}

fn app_identity(app_name: &str) -> String {
    canonical_app_identity(&fold(app_name))
}

/// A website target or an app identity. `code.exe` parses as a domain, so
/// executables are excluded first.
fn target(raw: &str) -> (&'static str, String) {
    let folded = fold(raw);
    match normalize_domain_target(&folded).filter(|_| !folded.ends_with(".exe")) {
        Some(domain) => ("domain", domain),
        None => ("app", canonical_app_identity(&folded)),
    }
}

pub fn custom_word_id(word: &CustomWord) -> String {
    let (kind, scope) = match &word.scope {
        TermScope::Global => ("global", String::new()),
        TermScope::App { app_name } => ("app", app_identity(app_name)),
        TermScope::Project { project_name } => ("project", fold(project_name)),
    };
    let (language, phrase) = scoped(&word.phrase, word.language.as_deref());
    id("cw", &[kind, &scope, &language, &phrase])
}

pub fn replacement_rule_id(rule: &TextReplacementRule) -> String {
    let (language, from) = scoped(&rule.from, rule.language.as_deref());
    id("rr", &[&language, &from])
}

pub fn snippet_id(snippet: &Snippet) -> String {
    let (language, trigger) = scoped(&snippet.trigger, snippet.language.as_deref());
    id("sn", &[&language, &trigger])
}

pub fn app_rule_id(rule: &AppFormattingRule) -> String {
    let (kind, value) = target(&rule.app_name);
    id("ar", &[kind, &value])
}

pub fn enabled_pack_id(pack_id: &str) -> String {
    id("ep", &[&fold(pack_id)])
}

/// Accepts a display name, an executable, a website or a tone-store key
/// (`google-chrome`, see the desktop's tone profile keys).
pub fn tone_profile_id(app_or_domain: &str) -> String {
    let (kind, value) = match target(app_or_domain) {
        ("app", app) => {
            let spaced = app.replace('-', " ");
            let spaced = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
            let name = match spaced.as_str() {
                "slack desktop" => "slack",
                "apple mail" => "mail",
                "cursor ide" => "cursor",
                other => other,
            };
            ("app", canonical_app_identity(name))
        }
        domain => domain,
    };
    id("tp", &[kind, &value])
}

pub fn writing_setting_id(field_key: &str) -> String {
    id("ws", &[&fold(field_key)])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// IDs already on users' devices: changing one tombstones the item on every
    /// client still computing the old value.
    #[test]
    fn ids_for_existing_app_names_never_change() {
        for (name, hash) in [
            ("winword", "a7aadab8c79c4f04f15084942d5e4bfc"),
            ("olk", "518a06017e156205d52f5c81a5c30112"),
            ("Microsoft Outlook", "62a3fa573141abf00d072c8707b076f6"),
            ("Visual Studio Code", "6c044140cd440ae5c3b3e11dd31f700b"),
            ("msedge", "e6615e272f474f8867876b6144a5ffcd"),
            ("cmd", "518a3da89f156205d52f5c81bcd33c46"),
            ("pwsh", "263fd347734f9d2d515e971e8f5c3f3b"),
            ("powershell", "73ee012a6c37e04029200fbcfc3d6cbd"),
        ] {
            let rule: AppFormattingRule =
                serde_json::from_value(serde_json::json!({"app_name": name, "preset": "Message"}))
                    .unwrap();
            assert_eq!(app_rule_id(&rule), format!("ar_{hash}"), "{name}");
            assert_eq!(tone_profile_id(name), format!("tp_{hash}"), "{name}");
        }
    }
}
