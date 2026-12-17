use std::cell::RefCell;

use clap::Parser;

use super::*;

#[derive(Default)]
struct MockRunner {
    installed: Vec<String>,
    calls: RefCell<Vec<(String, Option<String>)>>,
    unsupported: bool,
}

impl ShortcutRunner for MockRunner {
    fn supported(&self) -> bool {
        !self.unsupported
    }

    fn list(&self) -> Result<Vec<String>, ActionError> {
        Ok(self.installed.clone())
    }

    fn run(&self, name: &str, input: Option<&str>) -> Result<(), ActionError> {
        self.calls
            .borrow_mut()
            .push((name.into(), input.map(str::to_owned)));
        Ok(())
    }
}

#[derive(Parser)]
struct Cli {
    #[command(flatten)]
    action: ActionArgs,
}

fn args(argv: &[&str]) -> ActionArgs {
    Cli::try_parse_from(std::iter::once("action").chain(argv.iter().copied()))
        .unwrap()
        .action
}

fn runner(names: &[&str]) -> MockRunner {
    MockRunner {
        installed: names.iter().map(|name| (*name).to_owned()).collect(),
        ..MockRunner::default()
    }
}

#[test]
fn dangerous_names_override_allowlisting_and_unknown_names_default_to_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let names = [
        "SeNd Report",
        "DELETE Note",
        "Open Slack",
        "ClearCache",
        "Morning Routine",
    ];
    let runner = runner(&names);
    for name in names {
        let mut argv = vec!["run", name];
        if name != "Morning Routine" {
            argv.extend(["--allow-read-only", name]);
        }
        let response = args(&argv).execute(&runner, &b""[..], dir.path()).unwrap();
        assert!(matches!(
            response,
            Response::Run(ActionOutcome::ConfirmationRequired { .. })
        ));
    }
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn listing_and_running_share_the_exact_allowlist() {
    let dir = tempfile::tempdir().unwrap();
    let runner = runner(&["Open Calendar", "Create Reminder", "Email Report"]);
    let allow = [
        "--allow-read-only",
        "Open Calendar",
        "--allow-read-only",
        "Email Report",
    ];
    let response = args(&[&["list", "--json"][..], &allow].concat())
        .execute(&runner, &b""[..], dir.path())
        .unwrap();
    let json = serde_json::json!(response);
    assert_eq!(json["shortcuts"][0]["risk"], "safe");
    assert_eq!(json["shortcuts"][1]["risk"], "requires_confirmation");
    assert_eq!(json["shortcuts"][2]["risk"], "requires_confirmation");
    let response = args(&[&["run", "Open Calendar"][..], &allow].concat())
        .execute(&runner, &b""[..], dir.path())
        .unwrap();
    assert!(matches!(response, Response::Run(ActionOutcome::Executed)));
}

#[test]
fn token_matches_the_exact_request_and_can_only_run_once() {
    let dir = tempfile::tempdir().unwrap();
    let runner = runner(&["Send Report", "Send Update"]);
    let private = "private content $(example)";
    let pending = args(&["run", "Send Report", "--input-stdin"]);
    let response = pending
        .execute(&runner, private.as_bytes(), dir.path())
        .unwrap();
    let rendered = serde_json::json!(response);
    assert_eq!(rendered["status"], "confirmation_required");
    assert!(!rendered.to_string().contains(private));
    let token = rendered["action_id"].as_str().unwrap();
    let confirmed = args(&[
        "run",
        "Send Report",
        "--input-stdin",
        "--confirm-token",
        token,
    ]);
    let other = args(&[
        "run",
        "Send Update",
        "--input-stdin",
        "--confirm-token",
        token,
    ]);
    assert!(matches!(
        confirmed.execute(&runner, &b"changed"[..], dir.path()),
        Err(ActionError::InvalidToken)
    ));
    assert!(matches!(
        other.execute(&runner, private.as_bytes(), dir.path()),
        Err(ActionError::InvalidToken)
    ));
    assert!(runner.calls.borrow().is_empty());
    assert!(matches!(
        confirmed.execute(&runner, private.as_bytes(), dir.path()),
        Ok(Response::Run(ActionOutcome::Executed))
    ));
    assert!(matches!(
        confirmed.execute(&runner, private.as_bytes(), dir.path()),
        Err(ActionError::InvalidToken)
    ));
    assert_eq!(
        *runner.calls.borrow(),
        [("Send Report".into(), Some(private.into()))]
    );
}

#[test]
fn explicit_confirmation_preserves_private_input_and_redacts_debug() {
    let dir = tempfile::tempdir().unwrap();
    let runner = runner(&["Delete Note"]);
    let command = args(&[
        "run",
        "Delete Note",
        "--input",
        "private input",
        "--confirm",
    ]);
    let debug = format!("{command:?}");
    assert!(!debug.contains("private input"));
    assert!(!debug.contains("Delete Note"));
    assert!(matches!(
        command.execute(&runner, &b""[..], dir.path()),
        Ok(Response::Run(ActionOutcome::Executed))
    ));
    assert_eq!(
        *runner.calls.borrow(),
        [("Delete Note".into(), Some("private input".into()))]
    );
}

#[test]
fn missing_ambiguous_and_invalid_names_never_run() {
    let dir = tempfile::tempdir().unwrap();
    let runner = runner(&["Duplicated", "Duplicated"]);
    for (name, expected) in [
        ("Missing", ActionError::MissingShortcut),
        ("Duplicated", ActionError::AmbiguousShortcut),
        ("--version", ActionError::InvalidName),
    ] {
        let request = ActionRequest {
            name,
            intent: ActionIntent::RunShortcut,
            input: None,
        };
        assert_eq!(
            policy::route(&runner, &request, ConfirmationState::Explicit, dir.path()).unwrap_err(),
            expected
        );
    }
    assert!(runner.calls.borrow().is_empty());
}

#[test]
fn unsupported_platform_returns_before_reading_input() {
    struct Unreadable;
    impl Read for Unreadable {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("unsupported runner read stdin")
        }
    }

    let runner = MockRunner {
        unsupported: true,
        ..MockRunner::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let command = args(&["run", "Shortcut", "--input-stdin"]);
    assert!(matches!(
        command.execute(&runner, Unreadable, dir.path()),
        Err(ActionError::UnsupportedPlatform)
    ));
    #[cfg(not(target_os = "macos"))]
    assert!(matches!(
        command.execute(&PlatformRunner, Unreadable, dir.path()),
        Err(ActionError::UnsupportedPlatform)
    ));
}

#[test]
fn conflicting_flags_and_oversized_input_are_rejected() {
    assert!(Cli::try_parse_from([
        "action",
        "run",
        "Shortcut",
        "--input",
        "text",
        "--input-stdin"
    ])
    .is_err());
    assert!(Cli::try_parse_from([
        "action",
        "run",
        "Shortcut",
        "--confirm",
        "--confirm-token",
        "id"
    ])
    .is_err());
    let runner = runner(&["Shortcut"]);
    let dir = tempfile::tempdir().unwrap();
    let command = args(&["run", "Shortcut", "--input-stdin", "--confirm"]);
    let large_input = vec![b'a'; MAX_INPUT + 1];
    assert!(matches!(
        command.execute(&runner, large_input.as_slice(), dir.path()),
        Err(ActionError::InputTooLarge)
    ));
    assert!(runner.calls.borrow().is_empty());
}
