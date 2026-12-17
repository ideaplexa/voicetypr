use std::sync::LazyLock;

use regex::{Captures, Regex};

pub(super) struct PreparedSpeech {
    pub(super) text: String,
    pub(super) char_count: usize,
    pub(super) code_blocks_omitted: usize,
    pub(super) truncated: bool,
}

static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?:\x1b\]|\x{9d})[^\x07\x1b\x{9c}]*(?:\x07|\x1b\\|\x{9c}|$)",
        r"|(?:\x1b[P^_X]|[\x{90}\x{98}\x{9e}\x{9f}])[^\x1b\x{9c}]*(?:\x1b\\|\x{9c}|$)",
        r"|(?:\x1b\[|\x{9b})[0-?]*[ -/]*[@-~]",
        r"|\x1b[ -/]*[0-~]",
    ))
    .expect("valid ANSI pattern")
});
static LINE_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:>\s*|#{1,6}\s+|[-*+]\s+|\d+[.)]\s+)+").unwrap());
static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!?\[([^\[\]]*)\]\((?:[^()\n]|\([^()\n]*\))*\)").unwrap());
static INLINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"``([^`]+)``|`([^`]+)`|\*\*([^*]+)\*\*|__([^_]+)__|\*([^*\s](?:[^*]*?[^*\s])?)\*|\b_([^_]+)_\b|~~([^~]+)~~").unwrap()
});
static URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)<?(?:https?://|www\.)[^\s<>"`]+>?"#).unwrap());

pub(super) fn prepare_agent_reply_for_speech(raw: &str, max_chars: usize) -> PreparedSpeech {
    let ansi_free = ANSI.replace_all(raw, "");
    let readable: String = ansi_free
        .chars()
        .filter(|&ch| !ch.is_control() || matches!(ch, '\n' | '\r' | '\t'))
        .collect();
    let mut fence = None;
    let mut code_blocks_omitted = 0;
    let mut prose = String::new();

    for line in readable.lines() {
        let line = LINE_PREFIX.replace(line, "");
        let start = line.trim_start();
        let marker = start.chars().next().filter(|ch| matches!(ch, '`' | '~'));
        let width = marker.map_or(0, |marker| {
            start.chars().take_while(|&ch| ch == marker).count()
        });
        if let Some((opening, minimum_width)) = fence {
            if marker == Some(opening) && width >= minimum_width && start[width..].trim().is_empty()
            {
                fence = None;
            }
        } else if let Some(marker) = marker
            .filter(|&marker| width >= 3 && (marker == '~' || !start[width..].contains(marker)))
        {
            fence = Some((marker, width));
            code_blocks_omitted += 1;
            prose.push_str("code block omitted.\n");
        } else {
            let links = LINK.replace_all(&line, "$1");
            let urls = URL.replace_all(&links, shorten_url);
            let inline = INLINE.replace_all(&urls, |captures: &Captures<'_>| {
                captures
                    .iter()
                    .skip(1)
                    .flatten()
                    .next()
                    .unwrap()
                    .as_str()
                    .to_owned()
            });
            prose.push_str(&inline);
            prose.push('\n');
        }
    }

    let normalized = prose.split_whitespace().collect::<Vec<_>>().join(" ");
    let (text, truncated) = truncate(&normalized, max_chars);
    PreparedSpeech {
        text: text.to_owned(),
        char_count: text.chars().count(),
        code_blocks_omitted,
        truncated,
    }
}

fn shorten_url(captures: &Captures<'_>) -> String {
    let token = captures[0].trim_end_matches('>');
    let url = token.trim_end_matches(['.', ',', '!', '?', ';', ':', ')', ']', '}', '*', '_']);
    let suffix = &token[url.len()..];
    let url = url.trim_start_matches('<');
    let parsed = if url
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."))
    {
        reqwest::Url::parse(&format!("https://{url}"))
    } else {
        reqwest::Url::parse(url)
    };
    let host = parsed
        .as_ref()
        .ok()
        .and_then(reqwest::Url::host_str)
        .unwrap_or("link");
    format!("{host}{suffix}")
}

fn truncate(text: &str, max_chars: usize) -> (&str, bool) {
    let Some((cut, next)) = text.char_indices().nth(max_chars) else {
        return (text, false);
    };
    let prefix = &text[..cut];
    let word_end = if next == ' ' {
        prefix.len()
    } else {
        prefix.rfind(' ').unwrap_or(prefix.len())
    };
    let whole_words = &text[..word_end];
    let sentence_end = whole_words
        .char_indices()
        .filter(|&(offset, ch)| {
            matches!(ch, '.' | '!' | '?') && text.as_bytes().get(offset + 1) == Some(&b' ')
        })
        .map(|(offset, _)| offset + 1)
        .next_back();
    (&whole_words[..sentence_end.unwrap_or(word_end)], true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_agent_markdown_to_prose() {
        let reply = "# Summary\n- **Fixed** *the* _app_ in `src/lib.rs`.\n* [Build notes](https://site.test/a(b))\n> 2. Done.";
        assert_eq!(
            prepare_agent_reply_for_speech(reply, 200).text,
            "Summary Fixed the app in src/lib.rs. Build notes Done."
        );
    }

    #[test]
    fn omits_closed_nested_and_unclosed_fences() {
        let prepared = prepare_agent_reply_for_speech(
            "Start\n- ````rust\n```\nsecret();\n````\nMiddle\n~~~text\nprivate\n~~~\nEnd\n```\nunfinished",
            200,
        );
        assert_eq!(
            prepared.text,
            "Start code block omitted. Middle code block omitted. End code block omitted."
        );
        assert_eq!(prepared.code_blocks_omitted, 3);
    }

    #[test]
    fn strips_control_sequences_and_shortens_long_urls() {
        let reply = format!(
            "\x1b[31mReady\x1b[0m \x1b]8;;https://private.test\x1b\\now\x1b]8;;\x07. \x1bPprivate\x1b\\See <https://example.com/path?token={}> or www.example.org/docs.",
            "x".repeat(900)
        );
        assert_eq!(
            prepare_agent_reply_for_speech(&reply, 200).text,
            "Ready now. See example.com or www.example.org."
        );
    }

    #[test]
    fn truncates_at_sentence_or_word_boundaries_and_counts_unicode() {
        assert_eq!(
            prepare_agent_reply_for_speech("Done. Next steps follow.", 15).text,
            "Done."
        );
        let words = prepare_agent_reply_for_speech("Café κόσμος later", 11);
        assert_eq!(words.text, "Café κόσμος");
        assert_eq!(words.char_count, 11);
        assert!(words.truncated);
        assert_eq!(prepare_agent_reply_for_speech("κόσμος", 2).text, "κό");
        assert!(!prepare_agent_reply_for_speech("exact", 5).truncated);
        assert!(prepare_agent_reply_for_speech("text", 0).text.is_empty());
    }
}
