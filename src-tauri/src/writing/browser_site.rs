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
fn host_of(url: &str) -> Option<String> {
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

/// Classify a browser tab URL into an [`AppCategory`] without exposing the URL or host.
pub(crate) fn site_category(url: &str) -> Option<AppCategory> {
    let host = host_of(url)?;
    SITES
        .iter()
        .find_map(|&(known, category)| (known == host).then_some(category))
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
