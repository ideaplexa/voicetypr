//! Exercise the executable's route allowlist without loading credentials.
#[test]
fn command_help_and_parse_errors_are_handled_before_desktop_startup() {
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_voicetypr"))
            .args(args)
            .output()
            .unwrap()
    };
    let help = run(&["command", "--help"]);
    assert!(help.status.success());
    let usage = String::from_utf8(help.stdout).unwrap();
    for flag in ["--instruction", "--selection-file", "--json"] {
        assert!(usage.contains(flag));
    }
    let invalid = run(&["command", "--json", "--selection-file", "path-canary"]);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&invalid.stderr).contains("canary"));
    assert!(serde_json::from_slice::<serde_json::Value>(&invalid.stderr).is_ok());
}
