use super::*;

#[test]
fn unicode_matching_keeps_scope_enabled_state_and_exact_punctuation_priority() {
    let mut snippets = vec![
        Snippet {
            trigger: "Öffne".into(),
            body: "fallback".into(),
            language: Some("de".into()),
            enabled: true,
            preserve_literal: true,
        },
        Snippet {
            trigger: "öFFNE.".into(),
            body: "exact".into(),
            language: Some("de".into()),
            enabled: true,
            preserve_literal: true,
        },
    ];
    assert_eq!(
        match_snippet("ÖFFNE.", &snippets, Some("de-AT"))
            .unwrap()
            .body,
        "exact"
    );
    assert_eq!(
        match_snippet("ÖFFNE!", &snippets, Some("de-AT"))
            .unwrap()
            .body,
        "fallback"
    );
    assert!(match_snippet("ÖFFNE.", &snippets, Some("en")).is_none());
    assert!(match_snippet("ÖFFNE.", &snippets, None).is_none());
    snippets
        .iter_mut()
        .for_each(|snippet| snippet.enabled = false);
    assert!(match_snippet("ÖFFNE.", &snippets, Some("de")).is_none());
}

#[test]
fn simple_case_fold_matches_unicode_rules_without_regex() {
    assert!(eq_simple_case_fold("STRAẞE", "Straße"));
    assert!(!eq_simple_case_fold("STRASSE", "Straße"));
    assert!(eq_simple_case_fold("ΟΣ", "ος"));
    assert!(eq_simple_case_fold("ΟΣ", "οσ"));
    assert!(eq_simple_case_fold("ſ", "S"));
    assert!(eq_simple_case_fold("µ", "Μ"));
    assert!(eq_simple_case_fold("ПРИВЕТ", "привет"));
    assert!(!eq_simple_case_fold("İ", "i"));
    assert!(!eq_simple_case_fold("ＦＯＯ", "foo"));
    assert!(eq_simple_case_fold("Insert Note", "insert note"));
    assert!(!eq_simple_case_fold("Insert Note", "insert notes"));
    // Cherokee simple case folding maps both small ranges onto U+13A0..=U+13F5.
    assert!(eq_simple_case_fold(
        "\u{13A0}\u{13EF}\u{13F0}\u{13F5}",
        "\u{AB70}\u{ABBF}\u{13F8}\u{13FD}"
    ));
    assert!(eq_simple_case_fold(
        "\u{13A0}\u{ABBF}\u{13F8}\u{13F5}",
        "\u{AB70}\u{13EF}\u{13F0}\u{13FD}"
    ));
    assert!(!eq_simple_case_fold("\u{13A0}", "\u{13A1}"));
}
