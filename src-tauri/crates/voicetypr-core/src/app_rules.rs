//! Shared matching for explicit app-or-website formatting rules.
//!
//! Website targets are matched only against the take-scoped ephemeral browser
//! host. Raw URLs are never present here: rule targets are normalized when
//! settings are saved, and the browser host is extracted in memory and dropped
//! with the take.

use serde::{Deserialize, Serialize};

use crate::app_category::{classify, AppCategory};
use crate::browser_site::{host_matches_domain, normalize_domain_target};
use crate::context_hint::ContextHint;
use crate::preset::EnhancementPreset;

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AppDeliveryMode {
    /// Transcribe, polish and insert text, as Voicetypr always has.
    #[default]
    Text,
    /// Skip transcription and paste the voice clip itself as a file.
    AudioClip,
}

/// Whether an app rule chooses a style. Absent on rules saved before it existed,
/// which keep their old meaning (see `pipeline::destination_profile`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppRuleStyleMode {
    /// The global style and the automatic guidance for the app.
    Automatic,
    /// The rule's `preset`, replacing that guidance.
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppFormattingRule {
    pub app_name: String,
    pub preset: EnhancementPreset,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_mode: Option<AppRuleStyleMode>,
    /// Whether `preset` applies. Enter after pasting does not depend on it.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Press Enter once after a dictation pasted into this app, see
    /// `insertion::send`. Off unless the user turned it on.
    #[serde(default)]
    pub press_enter: bool,
    /// What a dictation into this app delivers. Missing in settings written
    /// before audio clips existed, so legacy rules deserialize as text.
    #[serde(default)]
    pub delivery_mode: AppDeliveryMode,
}

/// Domain matches always outrank app-name matches: a rule for
/// `mail.google.com` is more specific than one for `Google Chrome`.
const DOMAIN_MATCH_BASE: usize = 1 << 16;

pub fn domain_target(raw: &str) -> Option<String> {
    normalize_domain_target(raw)
}

/// Whether free-form target text is URL-shaped. Rejected URL-shaped input must
/// never fall back to a raw app name: paths, queries and fragments can carry
/// secrets, and a partial URL is never a stable application identity.
pub fn looks_like_url(raw: &str) -> bool {
    let value = raw.trim();
    let lower = value.to_ascii_lowercase();
    value.contains("://")
        || value.chars().any(|c| matches!(c, '?' | '#' | '/'))
        || lower.starts_with("http:")
        || lower.starts_with("https:")
}

/// Canonical cross-platform app identity for target matching. Windows process
/// stems (`chrome`, `msedge.exe`) and picker display names (`Google Chrome`,
/// `Microsoft Edge`) denote the same destination.
pub fn canonical_app_identity(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    match stem {
        "chrome" | "google chrome" => "google chrome".into(),
        "msedge" | "microsoft edge" => "microsoft edge".into(),
        "firefox" | "mozilla firefox" => "mozilla firefox".into(),
        "brave" | "brave browser" => "brave browser".into(),
        "code" | "vscode" | "vs code" | "visual studio code" => "visual studio code".into(),
        "arc" | "arc browser" => "arc browser".into(),
        _ => stem.into(),
    }
}

/// Identity for matching only: [`canonical_app_identity`] plus the other names
/// Voicetypr records for the same Windows app. Sync IDs are derived from the
/// canonical identity, so aliases belong here and never there. `pwsh` and
/// `powershell` are different shells: a rule for one never covers the other.
pub fn match_app_identity(raw: &str) -> String {
    let canonical = canonical_app_identity(raw);
    match canonical.as_str() {
        "code - insiders" | "vs code insiders" => "visual studio code - insiders",
        "opera internet browser" => "opera",
        "zen browser" => "zen",
        "windowsterminal" | "wt" | "windows terminal host" => "windows terminal",
        "wezterm-gui" => "wezterm",
        "powershell" => "windows powershell",
        "powershell 7" => "pwsh",
        "cmd" | "windows command processor" => "command prompt",
        "winword" => "microsoft word",
        "excel" => "microsoft excel",
        "powerpnt" => "microsoft powerpoint",
        "olk" | "outlook" => "microsoft outlook",
        "ms-teams" | "teams" => "microsoft teams",
        "onenote" => "microsoft onenote",
        "whatsapp.root" => "whatsapp",
        "telegram desktop" => "telegram",
        "explorer" | "windows explorer" => "file explorer",
        "mstsc" | "remote desktop connection" => "remote desktop",
        _ => return canonical,
    }
    .into()
}

pub fn same_app_identity(left: &str, right: &str) -> bool {
    match_app_identity(left) == match_app_identity(right)
}

/// Match specificity of one rule against the destination. Larger wins; equal
/// values are ties for the caller's tie-break policy.
pub fn rule_match_specificity(rule: &AppFormattingRule, active_app: &ContextHint) -> Option<usize> {
    let target = rule.app_name.trim().to_ascii_lowercase();
    if target.is_empty() {
        return None;
    }

    if let Some(domain) = domain_target(&target) {
        if let Some(host) = active_app.browser_host.as_deref() {
            if !host_matches_domain(host, &domain) {
                return None;
            }
            let exact = usize::from(host.trim_end_matches('.').eq_ignore_ascii_case(&domain));
            return Some(DOMAIN_MATCH_BASE + domain.len() * 2 + exact);
        }
    }

    app_name_target_matches(&target, active_app).then_some(target.len())
}

/// Case-insensitive app-name target matching shared by formatting rules and
/// Agent Note targets. Non-terminal apps use the established substring rule;
/// terminals require an exact name so a loose row never runs a command.
pub fn app_name_target_matches(target: &str, active_app: &ContextHint) -> bool {
    let dotted = target.trim().contains('.');
    let Some(app_name) = active_app.app_name.as_deref() else {
        return false;
    };
    let exact = classify(active_app) == AppCategory::Terminal || dotted;
    // Aliases only widen what the canonical identities already match.
    [canonical_app_identity, match_app_identity]
        .into_iter()
        .any(|identity| {
            let (target, app_name) = (identity(target), identity(app_name));
            !target.is_empty()
                && !app_name.is_empty()
                && if exact {
                    app_name == target
                } else {
                    app_name.contains(&target)
                }
        })
}

/// The first strongest matching rule. Ties keep settings order; callers that
/// need tie semantics use [`rule_match_specificity`] directly.
pub fn strongest_rule<'a, I>(
    rules: I,
    active_app: &ContextHint,
) -> Option<(&'a AppFormattingRule, usize)>
where
    I: IntoIterator<Item = &'a AppFormattingRule>,
{
    let mut strongest = None;
    for rule in rules {
        let Some(specificity) = rule_match_specificity(rule, active_app) else {
            continue;
        };
        if strongest
            .as_ref()
            .is_none_or(|(_, best)| specificity > *best)
        {
            strongest = Some((rule, specificity));
        }
    }
    strongest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str) -> AppFormattingRule {
        AppFormattingRule {
            app_name: name.into(),
            preset: EnhancementPreset::Message,
            style_mode: None,
            enabled: true,
            press_enter: false,
            delivery_mode: AppDeliveryMode::Text,
        }
    }

    fn browser(host: &str) -> ContextHint {
        ContextHint {
            app_name: Some("Google Chrome".into()),
            browser_host: Some(host.into()),
            ..ContextHint::default()
        }
    }

    #[test]
    fn a_domain_matches_exactly_and_on_a_dot_boundary_only() {
        let rule = rule("chatgpt.com");
        assert!(rule_match_specificity(&rule, &browser("chatgpt.com")).is_some());
        assert!(rule_match_specificity(&rule, &browser("foo.chatgpt.com")).is_some());
        assert!(rule_match_specificity(&rule, &browser("evilchatgpt.com")).is_none());
        assert!(rule_match_specificity(&rule, &browser("chatgpt.com.evil")).is_none());
    }

    #[test]
    fn domain_rules_outrank_browser_app_rules_and_longer_domains_win() {
        let chrome = rule("Chrome");
        let broad = rule("google.com");
        let exact = rule("mail.google.com");
        let app = browser("mail.google.com");
        assert_eq!(
            strongest_rule([&chrome, &broad, &exact], &app).map(|(rule, _)| rule.app_name.as_str()),
            Some("mail.google.com")
        );
        assert_eq!(
            strongest_rule([&chrome, &broad], &app).map(|(rule, _)| rule.app_name.as_str()),
            Some("google.com")
        );
    }

    #[test]
    fn picker_identities_match_windows_process_identities() {
        for (saved, runtime) in [
            ("Google Chrome", "chrome"),
            ("Google Chrome", "chrome.exe"),
            ("Microsoft Edge", "msedge"),
            ("Microsoft Edge", "msedge.exe"),
            ("Firefox", "mozilla firefox"),
            ("VS Code", "code.exe"),
            ("Arc", "arc browser"),
        ] {
            let app = ContextHint {
                app_name: Some(runtime.into()),
                ..ContextHint::default()
            };
            assert!(
                app_name_target_matches(saved, &app),
                "{saved} should match {runtime}"
            );
            assert!(same_app_identity(saved, runtime));
        }
        assert!(!same_app_identity("Google Chrome", "msedge.exe"));
    }

    #[test]
    fn display_names_match_saved_rules_without_merging_the_two_powershells() {
        for (saved, runtime) in [
            ("winword", "Microsoft Word"),
            ("Microsoft Outlook", "Outlook"),
            ("cmd", "Command Prompt"),
            ("VS Code", "VS Code Insiders"),
        ] {
            let app = ContextHint {
                app_name: Some(runtime.into()),
                ..ContextHint::default()
            };
            assert!(app_name_target_matches(saved, &app), "{saved} {runtime}");
        }
        for (left, right) in [
            ("pwsh", "powershell"),
            ("PowerShell 7", "Windows PowerShell"),
            ("pwsh", "Windows PowerShell"),
            ("powershell", "PowerShell 7"),
        ] {
            assert!(!same_app_identity(left, right), "{left} {right}");
            for (saved, runtime) in [(left, right), (right, left)] {
                let app = ContextHint {
                    app_name: Some(runtime.into()),
                    ..ContextHint::default()
                };
                assert!(!app_name_target_matches(saved, &app), "{saved} {runtime}");
            }
        }
    }

    #[test]
    fn dotted_app_targets_match_desktop_apps_without_widening_website_rules() {
        let code = ContextHint {
            app_name: Some("code.exe".into()),
            ..ContextHint::default()
        };
        assert!(rule_match_specificity(&rule("code.exe"), &code).is_some());
        assert!(rule_match_specificity(
            &rule("notepad.exe"),
            &ContextHint {
                app_name: Some("notepad.exe".into()),
                ..ContextHint::default()
            }
        )
        .is_some());

        let zoom = ContextHint {
            app_name: Some("zoom.us".into()),
            ..ContextHint::default()
        };
        assert!(rule_match_specificity(&rule("zoom.us"), &zoom).is_some());

        for (target, app_name) in [
            ("notepad.exe", "Notepad++"),
            ("app.exe", "WhatsApp"),
            ("mail.exe", "Apple Mail"),
        ] {
            let desktop = ContextHint {
                app_name: Some(app_name.into()),
                ..ContextHint::default()
            };
            assert!(
                rule_match_specificity(&rule(target), &desktop).is_none(),
                "{target} must not substring-match {app_name}"
            );
        }

        for app_name in ["Slack", "Google Chrome", "notgithub.com"] {
            let desktop = ContextHint {
                app_name: Some(app_name.into()),
                ..ContextHint::default()
            };
            assert!(
                rule_match_specificity(&rule("github.com"), &desktop).is_none(),
                "github.com must not match {app_name}"
            );
        }
        assert!(rule_match_specificity(&rule("github.com"), &browser("github.com")).is_some());
    }

    #[test]
    fn url_shaped_text_is_detected_before_domain_normalization() {
        for raw in [
            "https://localhost/private?token=example",
            "http://127.0.0.1/foo",
            "file:///etc/passwd",
            "example.com/path",
            "example.com?token=1",
            "example.com#fragment",
        ] {
            assert!(looks_like_url(raw), "{raw}");
        }
        for raw in ["Slack", "Visual Studio Code", "chatgpt.com"] {
            assert!(!looks_like_url(raw), "{raw}");
        }
    }
}
