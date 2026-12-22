//! Closed, zero-dependency host classifier for browser site awareness.
//!
//! Raw URLs and hostnames are never returned, cached, logged, or persisted:
//! [`site_category`] parses only the authority host in memory and returns an
//! `Option<AppCategory>` from the closed exact-host table.

use super::{classify, AppCategory, ContextHint};

/// Maximum URL length accepted by [`site_category`].
const MAX_URL_BYTES: usize = 4096;

/// Take-scoped ephemeral browser site snapshot for Polish prompt category resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct BrowserDestinationState {
    pub(crate) is_browser: bool,
    pub(crate) site_category: Option<AppCategory>,
    pub(crate) site_pending: bool,
}

/// The verified active-tab destination, extracted in memory for one take.
/// The host is never logged or persisted; it lives only in the take-scoped
/// queue/hint long enough to evaluate explicit website rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BrowserSite {
    pub(crate) host: String,
    pub(crate) category: Option<AppCategory>,
}

/// Closed exact-host lookup table. Subdomains never inherit from parent hosts.
const SITES: &[(&str, AppCategory)] = &[
    // AiApps
    ("chatgpt.com", AppCategory::AiApps),
    ("chat.openai.com", AppCategory::AiApps),
    ("claude.ai", AppCategory::AiApps),
    ("gemini.google.com", AppCategory::AiApps),
    ("perplexity.ai", AppCategory::AiApps),
    ("www.perplexity.ai", AppCategory::AiApps),
    ("aistudio.google.com", AppCategory::AiApps),
    ("poe.com", AppCategory::AiApps),
    ("copilot.microsoft.com", AppCategory::AiApps),
    ("grok.com", AppCategory::AiApps),
    ("chat.deepseek.com", AppCategory::AiApps),
    ("t3.chat", AppCategory::AiApps),
    // Email
    ("mail.google.com", AppCategory::Email),
    ("outlook.live.com", AppCategory::Email),
    ("outlook.office.com", AppCategory::Email),
    ("mail.yahoo.com", AppCategory::Email),
    ("mail.proton.me", AppCategory::Email),
    ("app.fastmail.com", AppCategory::Email),
    ("hey.com", AppCategory::Email),
    ("mail.superhuman.com", AppCategory::Email),
    // Chat
    ("app.slack.com", AppCategory::Chat),
    ("discord.com", AppCategory::Chat),
    ("teams.microsoft.com", AppCategory::Chat),
    ("web.whatsapp.com", AppCategory::Chat),
    ("web.telegram.org", AppCategory::Chat),
    ("messages.google.com", AppCategory::Chat),
    // Docs
    ("docs.google.com", AppCategory::Docs),
    ("coda.io", AppCategory::Docs),
    ("paper.dropbox.com", AppCategory::Docs),
    ("linear.app", AppCategory::Docs),
    // Notes (matches desktop Notion -> Notes)
    ("notion.so", AppCategory::Notes),
    ("www.notion.so", AppCategory::Notes),
    ("www.notion.com", AppCategory::Notes),
    // Code
    ("github.com", AppCategory::Code),
    ("gitlab.com", AppCategory::Code),
    ("bitbucket.org", AppCategory::Code),
    ("vscode.dev", AppCategory::Code),
    ("github.dev", AppCategory::Code),
    ("codepen.io", AppCategory::Code),
    ("stackblitz.com", AppCategory::Code),
    ("codesandbox.io", AppCategory::Code),
    ("replit.com", AppCategory::Code),
    // Social
    ("x.com", AppCategory::Social),
    ("twitter.com", AppCategory::Social),
    ("linkedin.com", AppCategory::Social),
    ("www.linkedin.com", AppCategory::Social),
    ("reddit.com", AppCategory::Social),
    ("www.reddit.com", AppCategory::Social),
    ("old.reddit.com", AppCategory::Social),
    ("bsky.app", AppCategory::Social),
    ("threads.net", AppCategory::Social),
];

/// Fail-closed RFC authority host parser. Extracts and validates only the
/// lowercased ASCII DNS host for `http`/`https` URLs.
pub(crate) fn host_of(url: &str) -> Option<String> {
    if url.len() > MAX_URL_BYTES
        || url.bytes().any(|b| b < 0x21 || b == 0x7f)
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let (scheme, rest) = url.split_once(':')?;
    let mut scheme_bytes = scheme.bytes();
    if !scheme_bytes.next()?.is_ascii_alphabetic()
        || !scheme_bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return None;
    }
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let after_slashes = rest.strip_prefix("//")?;
    let auth_end = after_slashes
        .find(['/', '?', '#'])
        .unwrap_or(after_slashes.len());
    let authority = &after_slashes[..auth_end];
    if authority.is_empty() || authority.contains('\\') {
        return None;
    }
    let host_port = match authority.rsplit_once('@') {
        Some((_, hp)) => hp,
        None => authority,
    };
    if host_port.is_empty() || host_port.contains('[') || host_port.contains(']') {
        return None;
    }
    let host = match host_port.split_once(':') {
        Some((host, port)) => {
            if port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            host
        }
        None => host_port,
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return None;
    }
    let lower = host.to_ascii_lowercase();
    if lower.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    if lower.split('.').any(|label| {
        label.is_empty()
            || label.starts_with('-')
            || label.ends_with('-')
            || label.starts_with("xn--")
    }) {
        return None;
    }
    Some(lower)
}

/// Normalize a user-entered website target: either a bare domain or a pasted
/// HTTP(S) URL. The clean output is a lowercase ASCII DNS host without scheme,
/// credentials, port, path, query, fragment, or a leading `www.`.
pub(crate) fn normalize_domain_target(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let host = if raw.contains("://") {
        host_of(raw)?
    } else {
        host_of(&format!("https://{raw}"))?
    };
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    (host.contains('.') && host.len() <= 253).then_some(host)
}

/// Whether an ephemeral browser host is exactly a website target or one of its
/// subdomains. The boundary check means `evilchatgpt.com` never matches
/// `chatgpt.com`.
pub(crate) fn host_matches_domain(host: &str, target: &str) -> bool {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    let target = target.trim().trim_end_matches('.').to_ascii_lowercase();
    !host.is_empty()
        && !target.is_empty()
        && (host == target
            || (host.len() > target.len()
                && host.ends_with(&target)
                && host.as_bytes()[host.len() - target.len() - 1] == b'.'))
}

/// Classify an already extracted lowercase host without exposing it.
pub(crate) fn category_for_host(host: &str) -> Option<AppCategory> {
    SITES
        .iter()
        .find_map(|&(known, category)| (known == host).then_some(category))
}

/// Extract the ephemeral site destination from a browser tab URL. The raw URL
/// is dropped by the caller immediately after this in-memory parse.
pub(crate) fn site_from_url(url: &str) -> Option<BrowserSite> {
    let host = host_of(url)?;
    let category = category_for_host(&host);
    Some(BrowserSite { host, category })
}

/// Classify a browser tab URL into an [`AppCategory`] without exposing the URL or host.
#[cfg(test)]
pub(crate) fn site_category(url: &str) -> Option<AppCategory> {
    site_from_url(url).and_then(|site| site.category)
}

/// Shared Polish category resolver used by both the writing pipeline and
/// `ai_lifecycle` warm-up.
///
/// Priority:
/// 1. Enabled matching physical app rule -> `None` (no automatic category nudge).
/// 2. Verified browser destination -> ephemeral `site_category`, else `Browser`.
/// 3. Ordinary desktop app -> physical `classify(hint)`.
pub(crate) fn resolve_polish_category(
    has_matching_app_rule: bool,
    physical_hint: Option<&ContextHint>,
    browser: BrowserDestinationState,
) -> Option<AppCategory> {
    if has_matching_app_rule {
        return None;
    }
    let hint = physical_hint?;
    if browser.is_browser {
        return Some(browser.site_category.unwrap_or(AppCategory::Browser));
    }
    Some(classify(hint))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn website_targets_normalize_urls_and_never_match_across_domain_boundaries() {
        assert_eq!(
            normalize_domain_target("https://www.ChatGPT.com/c/abc?x=1#top"),
            Some("chatgpt.com".into())
        );
        assert_eq!(
            normalize_domain_target("mail.google.com/mail/u/0"),
            Some("mail.google.com".into())
        );
        assert_eq!(
            normalize_domain_target("linear.app"),
            Some("linear.app".into())
        );
        assert_eq!(normalize_domain_target("Visual Studio Code"), None);
        assert_eq!(normalize_domain_target("https://localhost:3000"), None);
        assert!(host_matches_domain("foo.chatgpt.com", "chatgpt.com"));
        assert!(!host_matches_domain("evilchatgpt.com", "chatgpt.com"));
        assert!(!host_matches_domain("chatgpt.com.evil", "chatgpt.com"));
    }

    #[test]
    fn unknown_hosts_are_still_ephemeral_destinations_without_a_category() {
        let site = site_from_url("https://t3.chat/thread/abc?x=1").expect("valid host");
        assert_eq!(site.host, "t3.chat");
        assert_eq!(site.category, Some(AppCategory::AiApps));
        let unknown = site_from_url("https://example.com/path").expect("valid host");
        assert_eq!(unknown.host, "example.com");
        assert_eq!(unknown.category, None);
    }

    #[test]
    fn allowlisted_hosts_resolve_exact_categories_with_case_port_and_root_dot() {
        let cases = [
            // AiApps
            ("chatgpt.com", AppCategory::AiApps),
            ("chat.openai.com", AppCategory::AiApps),
            ("claude.ai", AppCategory::AiApps),
            ("gemini.google.com", AppCategory::AiApps),
            ("perplexity.ai", AppCategory::AiApps),
            ("www.perplexity.ai", AppCategory::AiApps),
            ("aistudio.google.com", AppCategory::AiApps),
            ("poe.com", AppCategory::AiApps),
            ("copilot.microsoft.com", AppCategory::AiApps),
            ("grok.com", AppCategory::AiApps),
            ("chat.deepseek.com", AppCategory::AiApps),
            ("t3.chat", AppCategory::AiApps),
            // Email
            ("mail.google.com", AppCategory::Email),
            ("outlook.live.com", AppCategory::Email),
            ("outlook.office.com", AppCategory::Email),
            ("mail.yahoo.com", AppCategory::Email),
            ("mail.proton.me", AppCategory::Email),
            ("app.fastmail.com", AppCategory::Email),
            ("hey.com", AppCategory::Email),
            ("mail.superhuman.com", AppCategory::Email),
            // Chat
            ("app.slack.com", AppCategory::Chat),
            ("discord.com", AppCategory::Chat),
            ("teams.microsoft.com", AppCategory::Chat),
            ("web.whatsapp.com", AppCategory::Chat),
            ("web.telegram.org", AppCategory::Chat),
            ("messages.google.com", AppCategory::Chat),
            // Docs
            ("docs.google.com", AppCategory::Docs),
            ("coda.io", AppCategory::Docs),
            ("paper.dropbox.com", AppCategory::Docs),
            ("linear.app", AppCategory::Docs),
            // Notes
            ("notion.so", AppCategory::Notes),
            ("www.notion.so", AppCategory::Notes),
            ("www.notion.com", AppCategory::Notes),
            // Code
            ("github.com", AppCategory::Code),
            ("gitlab.com", AppCategory::Code),
            ("bitbucket.org", AppCategory::Code),
            ("vscode.dev", AppCategory::Code),
            ("github.dev", AppCategory::Code),
            ("codepen.io", AppCategory::Code),
            ("stackblitz.com", AppCategory::Code),
            ("codesandbox.io", AppCategory::Code),
            ("replit.com", AppCategory::Code),
            // Social
            ("x.com", AppCategory::Social),
            ("twitter.com", AppCategory::Social),
            ("linkedin.com", AppCategory::Social),
            ("www.linkedin.com", AppCategory::Social),
            ("reddit.com", AppCategory::Social),
            ("www.reddit.com", AppCategory::Social),
            ("old.reddit.com", AppCategory::Social),
            ("bsky.app", AppCategory::Social),
            ("threads.net", AppCategory::Social),
        ];

        assert_eq!(cases.len(), SITES.len(), "test must cover every host");
        for (host, expected) in cases {
            assert_eq!(
                site_category(&format!("https://{host}/path?q=1#frag")),
                Some(expected),
                "https plain failed for {host}"
            );
            assert_eq!(
                site_category(&format!("HTTPS://{}:443/", host.to_ascii_uppercase())),
                Some(expected),
                "uppercase + :443 failed for {host}"
            );
            assert_eq!(
                site_category(&format!("http://{host}.:80/")),
                Some(expected),
                "trailing root dot + :80 failed for {host}"
            );
        }
    }

    #[test]
    fn spoofing_and_non_http_inputs_are_rejected() {
        let too_long = format!("https://chatgpt.com/{}", "a".repeat(4096));
        let negative_cases = [
            "",
            "chatgpt.com",
            "https://evil-chatgpt.com/",
            "https://chatgpt.com.attacker.tld/",
            "https://sub.chatgpt.com/",
            "https://chatgpt.com@evil.example/",
            "https://a@chatgpt.com@evil.example/",
            "https://xn--chatgpt-00a.com/",
            "https://XN--chatgpt-00a.com/",
            "https://evil.example/chatgpt.com?next=mail.google.com#claude.ai",
            "http://127.0.0.1/",
            "http://127.0.0.1:8080/",
            "http://[::1]/",
            "http://[::1]:443/",
            "https://chatgpt.com:/",
            "https://chatgpt.com:abc/",
            "https://chatgpt.com:123456/",
            "https://chatgpt.com../",
            "https://.chatgpt.com/",
            "https://chat..gpt.com/",
            "https://",
            "https:///path",
            "https://user@/",
            "file:///Users/test/chatgpt.com",
            "chrome://settings",
            "chrome-extension://abcdef/chatgpt.com",
            "about:blank",
            "javascript:alert('chatgpt.com')",
            "data:text/html,https://chatgpt.com",
            "blob:https://chatgpt.com/123",
            "edge://settings",
            "brave://settings",
            "view-source:https://chatgpt.com/",
            "https://chatgpt.com/\n",
            "https://chatgpt.com/ space",
            "https://chatgpt.com/\x00",
            "https://chatgpt.com/\x7f",
            too_long.as_str(),
        ];

        for input in negative_cases {
            assert_eq!(
                site_category(input),
                None,
                "expected None for rejected/spoofed input: {input:?}"
            );
        }
    }

    #[test]
    fn credential_stripping_allows_real_host_without_retaining_credentials() {
        assert_eq!(
            site_category("https://user:pass@mail.google.com/secret?token=123#inbox"),
            Some(AppCategory::Email)
        );
        assert_eq!(
            host_of("https://user:pass@mail.google.com/secret?token=123#inbox").as_deref(),
            Some("mail.google.com")
        );
    }

    #[test]
    fn resolve_polish_category_enforces_precedence_and_aside_default() {
        let chrome = ContextHint {
            app_name: Some("Google Chrome".into()),
            ..Default::default()
        };
        let aside = ContextHint {
            app_name: Some("Aside".into()),
            process_path: Some("/Applications/Aside.app".into()),
            ..Default::default()
        };
        let slack = ContextHint {
            app_name: Some("Slack".into()),
            ..Default::default()
        };

        // 1. Explicit matching physical app rule suppresses automatic category nudge.
        assert_eq!(
            resolve_polish_category(
                true,
                Some(&chrome),
                BrowserDestinationState {
                    is_browser: true,
                    site_category: Some(AppCategory::Email),
                    site_pending: false,
                },
            ),
            None
        );

        // 2. Verified browser destination uses site_category, else Browser.
        assert_eq!(
            resolve_polish_category(
                false,
                Some(&chrome),
                BrowserDestinationState {
                    is_browser: true,
                    site_category: Some(AppCategory::AiApps),
                    site_pending: false,
                },
            ),
            Some(AppCategory::AiApps)
        );
        assert_eq!(
            resolve_polish_category(
                false,
                Some(&chrome),
                BrowserDestinationState {
                    is_browser: true,
                    site_category: None,
                    site_pending: false,
                },
            ),
            Some(AppCategory::Browser)
        );

        // Aside verified browser destination defaults to Browser on unknown tabs,
        // while physical classify(&aside) remains AiApps.
        assert_eq!(classify(&aside), AppCategory::AiApps);
        assert_eq!(
            resolve_polish_category(
                false,
                Some(&aside),
                BrowserDestinationState {
                    is_browser: true,
                    site_category: None,
                    site_pending: false,
                },
            ),
            Some(AppCategory::Browser)
        );
        assert_eq!(
            resolve_polish_category(
                false,
                Some(&aside),
                BrowserDestinationState {
                    is_browser: true,
                    site_category: Some(AppCategory::Email),
                    site_pending: false,
                },
            ),
            Some(AppCategory::Email)
        );

        // 3. Ordinary desktop app falls back to physical classify().
        assert_eq!(
            resolve_polish_category(false, Some(&slack), BrowserDestinationState::default()),
            Some(AppCategory::Chat)
        );

        // No active app -> None even if browser state was stale.
        assert_eq!(
            resolve_polish_category(
                false,
                None,
                BrowserDestinationState {
                    is_browser: true,
                    site_category: Some(AppCategory::AiApps),
                    site_pending: false,
                },
            ),
            None
        );
    }

    #[test]
    fn backslash_authorities_fail_closed() {
        assert_eq!(site_category("https://evil.example\\@chatgpt.com/"), None);
        assert_eq!(site_category("https://chatgpt.com\\@evil.example/"), None);
        assert_eq!(site_category("https://chatgpt.com\\path"), None);
    }
}
