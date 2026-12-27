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
