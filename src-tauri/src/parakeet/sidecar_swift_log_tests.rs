/// The sidecar's stderr is forwarded to the app log, and a native error's
/// localized text can name a file or carry other private text.
#[test]
fn the_sidecar_never_logs_localized_error_text() {
    let source = include_str!("../../../sidecar/parakeet-swift/Sources/main.swift");
    let leaks: Vec<_> = source
        .lines()
        .filter(|line| {
            line.trim_start().starts_with("log(")
                && (line.contains("localizedDescription") || line.contains("\\(language)"))
        })
        .collect();
    assert!(leaks.is_empty(), "{leaks:#?}");
}
