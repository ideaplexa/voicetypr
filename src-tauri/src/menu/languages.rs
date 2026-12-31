//! ISO language sets for the curated engines; no provider calls while building menus.
// Provider tables verified 2026-10-03 (Cohere 2026-12-07: Transcribe 2 and
// Transcribe 2 Nano cover the same 14 languages as the first model):
// https://soniox.com/docs/stt/concepts/supported-languages
// https://docs.cohere.com/docs/transcribe
// https://developers.deepgram.com/docs/models-languages-overview/
const SONIOX: &str = "af sq ar az eu be bn bs bg ca zh hr cs da nl en et fi fr gl de el gu he hi hu id it ja kn kk ko lv lt mk ms ml mr no fa pl pt pa ro ru sr sk sl es sw sv tl ta te th tr uk ur vi cy";
const COHERE: &str = "en de fr it es pt el nl pl vi zh ar ja ko";
const NOVA_2: &str = "bg ca zh cs da nl en et fi fr de el hi hu id it ja ko lv lt ms no pl pt ro ru sk es sv th tr uk vi";
const NOVA_3: &str = "af ar hy as be bn bs bg ca zh hr cs da nl en et fi fr ka de el gu he hi hu id it ja kn kk ko lv lt mk ms mr mn ne no ps fa pl pt pa ro ru sr sk sl es sv tl ta te th tr uk ur vi";
const GEMINI: &str = "af am ar hy as az be bn bs bg my yue ca km hr cs da nl en et fa fi fr gl ka de el gu ha he hi hu is id it ja kn kk ko lv ln lt mk ms ml mt zh mr mn ne no pl pt pa ro ru sr sd sk sl es sw sv tg te th tr uk uz vi";
const MUSE: &str = "ar bn nl en fr de he hi id it ja kn ko ms zh mr pl pt es tl ta te th tr vi";
// Universal-2's 99 base language codes. AssemblyAI 3.7 requests always
// include Universal-2 as their fallback, so both curated models have this reach.
const ASSEMBLYAI: &str = "en es fr de it pt nl af sq am ar hy as az ba eu be bn bs br bg my ca zh hr cs da et fo fi gl ka el gu ht ha haw he hi hu is id ja jw kn kk km ko lo la lv ln lt lb mk mg ms ml mt mi mr mn ne no nn oc pa ps fa pl ro ru sa sr sn sd si sk sl so su sw sv tl tg ta tt te th bo tr tk uk ur uz vi cy yi yo";
fn codes(model: &str, engine: &str, cloud_model: Option<&str>) -> Vec<&'static str> {
    if engine == "tinyasr" {
        if let Ok(pack) = crate::tinyasr::catalog::pack(model) {
            let mut codes: Vec<&'static str> = pack.languages.iter().map(String::as_str).collect();
            codes.push("auto");
            return codes;
        }
        let mut codes = crate::tinyasr::catalog::languages();
        codes.push("auto");
        return codes;
    }
    if let Some(definition) = crate::parakeet::models::AVAILABLE_MODELS
        .iter()
        .find(|m| m.id == model)
    {
        definition.languages.to_vec()
    } else if engine == "whisper" && model.ends_with(".en") {
        vec!["en"]
    } else if let Some(set) = match engine {
        "cohere" => Some(COHERE),
        "soniox" => Some(SONIOX),
        "deepgram" if cloud_model == Some("nova-2") => Some(NOVA_2),
        "deepgram" => Some(NOVA_3),
        "gemini" => Some(GEMINI),
        "muse" => Some(MUSE),
        "assemblyai" => Some(ASSEMBLYAI),
        _ => None,
    } {
        set.split_whitespace().collect()
    } else {
        crate::whisper::languages::SUPPORTED_LANGUAGES
            .keys()
            .copied()
            .filter(|&code| {
                !(engine == "whisper"
                    && model == crate::whisper::manager::MULTILINGUAL_SMALL
                    && code == "yue")
            })
            .collect()
    }
}

/// Windows x64 runs Parakeet through ONNX, which takes no language: the model
/// picks one itself (`parakeet/manager.rs`, `language: None`).
const PARAKEET_IGNORES_LANGUAGE: bool = cfg!(all(target_os = "windows", target_arch = "x86_64"));

/// What a dictation does with the language the user chose. Content-free.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum LanguageResolution {
    Honoured {
        language: String,
    },
    /// The source cannot transcribe `requested` and is given `used` instead.
    Unsupported {
        requested: String,
        used: String,
    },
    /// The source picks the language itself and ignores `requested`.
    AutoDetects {
        requested: String,
    },
}

impl LanguageResolution {
    /// The language the source is asked for, if it takes one.
    pub fn used(&self) -> Option<&str> {
        match self {
            Self::Honoured { language } => Some(language),
            Self::Unsupported { used, .. } => Some(used),
            Self::AutoDetects { .. } => None,
        }
    }

    /// The user's choice.
    pub fn requested(&self) -> &str {
        match self {
            Self::Honoured { language } => language,
            Self::Unsupported { requested, .. } | Self::AutoDetects { requested } => requested,
        }
    }

    pub fn honoured(&self) -> bool {
        matches!(self, Self::Honoured { .. })
    }
}

/// The one rule for the user's spoken language against a source. The saved
/// choice is never changed; a source that cannot honour it says so here.
/// `remote` is another Voicetypr, which applies the language itself.
pub fn resolve(
    engine: &str,
    model: &str,
    cloud_model: Option<&str>,
    requested: &str,
) -> LanguageResolution {
    let requested = crate::tinyasr::catalog::speech_code(engine, requested).to_string();
    if engine == "remote" {
        return LanguageResolution::Honoured {
            language: requested,
        };
    }
    let codes = codes(model, engine, cloud_model);
    if engine == "parakeet" && PARAKEET_IGNORES_LANGUAGE && codes.len() > 1 {
        return LanguageResolution::AutoDetects { requested };
    }
    if !codes.contains(&requested.as_str()) {
        let used = if codes.contains(&"en") {
            "en"
        } else {
            codes.first().copied().unwrap_or("en")
        }
        .to_string();
        return LanguageResolution::Unsupported { requested, used };
    }
    LanguageResolution::Honoured {
        language: requested,
    }
}

/// Whether the source can transcribe the language at all, including one that
/// picks the language itself.
pub fn can_transcribe(engine: &str, model: &str, requested: &str) -> bool {
    let requested = crate::tinyasr::catalog::speech_code(engine, requested);
    codes(model, engine, None).contains(&requested)
}

/// Whether the source's language table explicitly contains `requested`,
/// without normalizing unknown codes through Whisper's `"en"` fallback (which
/// would otherwise cause Parakeet/Whisper to claim non-Whisper codes like
/// `ku`, `ky`, or `or`).
pub fn supports_language_exact(engine: &str, model: &str, requested: &str) -> bool {
    let normalized = requested.trim().to_ascii_lowercase();
    let canonical = normalized.split(['-', '_']).next().unwrap_or("");
    let supported = codes(model, engine, None);
    supported.contains(&normalized.as_str()) || supported.contains(&canonical)
}

/// Whether any of the actually installed TinyASR packs covers `requested`.
/// Never treats uninstalled catalog packs as installed.
pub fn tinyasr_installed_covers(
    installed_packs: &[&'static crate::tinyasr::catalog::Asset],
    requested: &str,
) -> bool {
    if installed_packs.is_empty() {
        return false;
    }
    let requested = crate::tinyasr::catalog::speech_code("tinyasr", requested);
    if requested == "auto" {
        return true;
    }
    crate::tinyasr::catalog::matching(requested, |pack| {
        installed_packs.iter().any(|p| p.id == pack.id)
    })
    .is_some()
}

fn tinyasr_installed_codes(
    installed_packs: &[&'static crate::tinyasr::catalog::Asset],
) -> Vec<&'static str> {
    if installed_packs.is_empty() {
        return Vec::new();
    }
    let mut codes: Vec<&'static str> = installed_packs
        .iter()
        .flat_map(|pack| pack.languages.iter().map(String::as_str))
        .collect();
    codes.sort_unstable();
    codes.dedup();
    codes.push("auto");
    codes
}

/// Resolve `requested` strictly against the TinyASR packs currently installed
/// on disk (never the union of all 38 catalog packs).
pub fn resolve_tinyasr_installed(
    installed_packs: &[&'static crate::tinyasr::catalog::Asset],
    requested: &str,
) -> LanguageResolution {
    let requested = crate::tinyasr::catalog::speech_code("tinyasr", requested).to_string();
    let codes = tinyasr_installed_codes(installed_packs);
    if !codes.contains(&requested.as_str()) {
        let used = if codes.contains(&"en") {
            "en"
        } else {
            codes.first().copied().unwrap_or("en")
        }
        .to_string();
        return LanguageResolution::Unsupported { requested, used };
    }
    LanguageResolution::Honoured {
        language: requested,
    }
}

/// Supported `(code, name)` menu entries strictly for the installed TinyASR packs.
pub fn supported_tinyasr_installed(
    installed_packs: &[&'static crate::tinyasr::catalog::Asset],
) -> Vec<(String, String)> {
    format_supported(tinyasr_installed_codes(installed_packs))
}

pub fn supported(model: &str, engine: &str, cloud_model: Option<&str>) -> Vec<(String, String)> {
    format_supported(codes(model, engine, cloud_model))
}

fn format_supported(codes: Vec<&'static str>) -> Vec<(String, String)> {
    let common = ["en", "es", "fr", "de", "zh", "ja", "pt", "hi"];
    let mut languages = codes
        .into_iter()
        .map(|code| {
            (
                code.to_owned(),
                crate::whisper::languages::SUPPORTED_LANGUAGES
                    .get(code)
                    .map(|l| l.name)
                    .unwrap_or(match code {
                        "auto" => "Auto-detect",
                        "ku" => "Kurdish",
                        "or" => "Odia",
                        "ky" => "Kyrgyz",
                        _ => code,
                    })
                    .to_owned(),
            )
        })
        .collect::<Vec<_>>();
    languages.sort_by_key(|(code, name)| {
        (
            common.iter().position(|c| c == code).unwrap_or(8),
            name.clone(),
        )
    });
    languages
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_source_that_cannot_do_the_language_says_so_and_names_what_it_uses() {
        assert_eq!(
            resolve("whisper", "base.en", None, "de"),
            LanguageResolution::Unsupported {
                requested: "de".into(),
                used: "en".into()
            }
        );
        assert_eq!(
            resolve("parakeet", "parakeet-tdt-0.6b-v2", None, "fr"),
            LanguageResolution::Unsupported {
                requested: "fr".into(),
                used: "en".into()
            }
        );
        assert_eq!(
            resolve("cohere", "cohere", None, "hi"),
            LanguageResolution::Unsupported {
                requested: "hi".into(),
                used: "en".into()
            }
        );
        assert_eq!(
            resolve("deepgram", "deepgram", Some("nova-2"), "ar"),
            LanguageResolution::Unsupported {
                requested: "ar".into(),
                used: "en".into()
            }
        );
        assert!(resolve("soniox", "soniox", None, "bn").honoured());
        assert!(resolve("gemini", "gemini", None, "bn").honoured());
        assert_eq!(
            resolve("gemini", "gemini", None, "ta"),
            LanguageResolution::Unsupported {
                requested: "ta".into(),
                used: "en".into()
            }
        );
        assert!(resolve("muse", "muse", None, "bn").honoured());
        assert!(resolve("assemblyai", "assemblyai", None, "bn").honoured());
        assert_eq!(
            resolve("muse", "muse", None, "ur"),
            LanguageResolution::Unsupported {
                requested: "ur".into(),
                used: "en".into()
            }
        );
        assert!(resolve("whisper", "large-v3", None, "pl").honoured());
        assert!(resolve("remote", "small.en", None, "ja").honoured());
    }
    #[test]
    fn parakeet_on_windows_x64_is_described_as_auto_detecting() {
        let german = resolve("parakeet", "parakeet-tdt-0.6b-v3", None, "de");
        if PARAKEET_IGNORES_LANGUAGE {
            assert_eq!(
                german,
                LanguageResolution::AutoDetects {
                    requested: "de".into()
                }
            );
            assert_eq!(german.used(), None);
        } else {
            assert_eq!(
                german,
                LanguageResolution::Honoured {
                    language: "de".into()
                }
            );
        }
        let japanese = resolve("parakeet", "parakeet-tdt-0.6b-v3", None, "ja");
        if PARAKEET_IGNORES_LANGUAGE {
            assert_eq!(
                japanese,
                LanguageResolution::AutoDetects {
                    requested: "ja".into()
                },
                "a multilingual model that detects never promises English"
            );
        } else {
            assert_eq!(japanese.used(), Some("en"));
        }
        assert_eq!(
            resolve("parakeet", "parakeet-tdt-0.6b-v2", None, "en"),
            LanguageResolution::Honoured {
                language: "en".into()
            },
            "an English-only model has nothing to detect"
        );
    }
    #[test]
    fn local_languages_match_model_catalog() {
        assert_eq!(
            supported("tiny.en", "whisper", None),
            [("en".into(), "English".into())]
        );
        for model in crate::parakeet::models::AVAILABLE_MODELS.iter() {
            assert_eq!(
                supported(model.id, "parakeet", None).len(),
                model.languages.len()
            );
        }
    }
    #[test]
    fn cloud_languages_are_provider_and_model_specific() {
        assert_eq!(supported("cohere", "cohere", None).len(), 14);
        assert!(!supported("cohere", "cohere", None)
            .iter()
            .any(|(code, _)| code == "hi"));
        for model in ["cohere-transcribe-2.0", "cohere-transcribe-2.0-nano"] {
            let mut codes: Vec<String> = supported("cohere", "cohere", Some(model))
                .into_iter()
                .map(|(code, _)| code)
                .collect();
            codes.sort();
            assert_eq!(
                codes,
                [
                    "ar", "de", "el", "en", "es", "fr", "it", "ja", "ko", "nl", "pl", "pt", "vi",
                    "zh"
                ]
            );
            assert!(resolve("cohere", "cohere", Some(model), "el").honoured());
            assert_eq!(
                resolve("cohere", "cohere", Some(model), "auto").used(),
                Some("en")
            );
        }
        assert!(supported("soniox", "soniox", None)
            .iter()
            .any(|(code, _)| code == "bn"));
        assert!(
            supported("deepgram", "deepgram", Some("nova-3")).len()
                > supported("deepgram", "deepgram", Some("nova-2")).len()
        );
        assert_eq!(supported("gemini", "gemini", None).len(), 70);
        for code in ["bn", "hi", "kn", "mr", "te", "zh", "no"] {
            assert!(supported("gemini", "gemini", None)
                .iter()
                .any(|(supported, _)| supported == code));
        }
        assert_eq!(supported("muse", "muse", None).len(), 25);
        assert_eq!(supported("assemblyai", "assemblyai", None).len(), 99);
        for code in ["bn", "hi", "kn", "mr", "ta", "te"] {
            assert!(supported("muse", "muse", None)
                .iter()
                .any(|(supported, _)| supported == code));
        }
    }

    #[test]
    fn installed_bn_tinyasr_pack_does_not_claim_coverage_for_ja_or_ta() {
        let bn = crate::tinyasr::catalog::pack("bn").expect("bn pack in catalog");
        let installed = [bn];

        assert!(tinyasr_installed_covers(&installed, "bn"));
        assert!(tinyasr_installed_covers(&installed, "auto"));
        assert!(!tinyasr_installed_covers(&installed, "ja"));
        assert!(!tinyasr_installed_covers(&installed, "ta"));

        assert!(resolve_tinyasr_installed(&installed, "bn").honoured());
        assert!(resolve_tinyasr_installed(&installed, "auto").honoured());
        assert!(!resolve_tinyasr_installed(&installed, "ja").honoured());
        assert!(!resolve_tinyasr_installed(&installed, "ta").honoured());

        assert!(can_transcribe("tinyasr", "bn", "bn"));
        assert!(!can_transcribe("tinyasr", "bn", "ja"));
        assert!(!can_transcribe("tinyasr", "bn", "ta"));

        let codes: Vec<String> = supported_tinyasr_installed(&installed)
            .into_iter()
            .map(|(code, _)| code)
            .collect();
        assert!(codes.contains(&"bn".to_string()));
        assert!(!codes.contains(&"ja".to_string()));
        assert!(!codes.contains(&"ta".to_string()));
    }

    #[test]
    fn supports_language_exact_does_not_map_non_whisper_codes_to_english() {
        for code in ["ku", "ky", "or"] {
            assert!(
                !supports_language_exact("parakeet", "parakeet-tdt-0.6b-v3", code),
                "Parakeet V3 must not claim {code} via English fallback"
            );
            assert!(
                !supports_language_exact("whisper", "large-v3-turbo", code),
                "Whisper must not claim {code} via English fallback"
            );
        }
        assert!(supports_language_exact(
            "parakeet",
            "parakeet-tdt-0.6b-v3",
            "en"
        ));
        assert!(supports_language_exact(
            "parakeet",
            "parakeet-tdt-0.6b-v3",
            "de"
        ));
        assert!(!supports_language_exact(
            "parakeet",
            "parakeet-tdt-0.6b-v3",
            "bn"
        ));
        assert!(supports_language_exact("whisper", "large-v3-turbo", "bn"));
    }
}
