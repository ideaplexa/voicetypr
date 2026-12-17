mod macos;
mod policy;

use std::io::Read;

use clap::{Args, Subcommand};
use serde::Serialize;

use self::macos::PlatformRunner;
use self::policy::{ActionIntent, ActionOutcome, ActionRequest, ActionRisk, ConfirmationState};

const MAX_INPUT: usize = 256 * 1024;

#[derive(Args)]
pub(crate) struct ActionArgs {
    /// Trust this exact shortcut name after reviewing its workflow. Repeatable.
    #[arg(long, global = true, value_name = "SHORTCUT_NAME")]
    allow_read_only: Vec<String>,
    /// Emit structured JSON.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: ActionCommand,
}

impl std::fmt::Debug for ActionArgs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ActionArgs").finish_non_exhaustive()
    }
}

#[derive(Subcommand)]
enum ActionCommand {
    /// List installed shortcuts and their inferred risk.
    List,
    /// Run an exact installed shortcut name.
    Run {
        shortcut_name: String,
        /// Shortcut input. Use --input-stdin for private text.
        #[arg(long, conflicts_with = "input_stdin")]
        input: Option<String>,
        /// Read shortcut input from stdin.
        #[arg(long)]
        input_stdin: bool,
        /// Explicitly approve this invocation.
        #[arg(long, conflicts_with = "confirm_token")]
        confirm: bool,
        /// Approve a pending action with its single-use action_id (valid for five minutes).
        #[arg(long)]
        confirm_token: Option<String>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum ActionError {
    UnsupportedPlatform,
    InvalidName,
    MissingShortcut,
    AmbiguousShortcut,
    InvalidToken,
    TokenStorage,
    InputTooLarge,
    InputUnavailable,
    #[cfg(target_os = "macos")]
    LaunchFailed,
    #[cfg(target_os = "macos")]
    NonZeroExit,
    #[cfg(target_os = "macos")]
    TimedOut,
    #[cfg(target_os = "macos")]
    OutputTooLarge,
    #[cfg(target_os = "macos")]
    InvalidOutput,
}

trait ShortcutRunner {
    fn supported(&self) -> bool {
        true
    }
    fn list(&self) -> Result<Vec<String>, ActionError>;
    fn run(&self, name: &str, input: Option<&str>) -> Result<(), ActionError>;
}

#[derive(Serialize)]
struct ShortcutListing {
    name: String,
    risk: ActionRisk,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Response {
    List { shortcuts: Vec<ShortcutListing> },
    Run(ActionOutcome),
}

impl ActionArgs {
    pub(crate) fn wants_json(&self) -> bool {
        self.json
    }

    fn intent(&self, name: &str) -> ActionIntent {
        if self.allow_read_only.iter().any(|allowed| allowed == name) {
            ActionIntent::RunReadOnlyShortcut
        } else {
            ActionIntent::RunShortcut
        }
    }

    fn execute(
        &self,
        runner: &impl ShortcutRunner,
        stdin: impl Read,
        token_dir: &std::path::Path,
    ) -> Result<Response, ActionError> {
        if !runner.supported() {
            return Err(ActionError::UnsupportedPlatform);
        }
        match &self.command {
            ActionCommand::List => {
                let shortcuts = runner
                    .list()?
                    .into_iter()
                    .map(|name| ShortcutListing {
                        risk: policy::classify(&name, self.intent(&name)),
                        name,
                    })
                    .collect();
                Ok(Response::List { shortcuts })
            }
            ActionCommand::Run {
                shortcut_name,
                input,
                input_stdin,
                confirm,
                confirm_token,
            } => {
                let stdin_input = if *input_stdin {
                    let mut data = Vec::new();
                    stdin
                        .take((MAX_INPUT + 1) as u64)
                        .read_to_end(&mut data)
                        .map_err(|_| ActionError::InputUnavailable)?;
                    if data.len() > MAX_INPUT {
                        return Err(ActionError::InputTooLarge);
                    }
                    Some(String::from_utf8(data).map_err(|_| ActionError::InputUnavailable)?)
                } else {
                    None
                };
                let input = stdin_input.as_deref().or(input.as_deref());
                if input.is_some_and(|text| text.len() > MAX_INPUT) {
                    return Err(ActionError::InputTooLarge);
                }
                let confirmation = match confirm_token.as_deref() {
                    Some(token) => ConfirmationState::Token(token),
                    None if *confirm => ConfirmationState::Explicit,
                    None => ConfirmationState::Unconfirmed,
                };
                let request = ActionRequest {
                    name: shortcut_name,
                    intent: self.intent(shortcut_name),
                    input,
                };
                policy::route(runner, &request, confirmation, token_dir).map(Response::Run)
            }
        }
    }
}

pub(crate) fn run(args: &ActionArgs) -> i32 {
    let result = args.execute(
        &PlatformRunner,
        std::io::stdin().lock(),
        &std::env::temp_dir(),
    );
    match result {
        Ok(response) => {
            if args.json {
                println!("{}", serde_json::json!(response));
            } else {
                match &response {
                    Response::List { shortcuts } => {
                        for shortcut in shortcuts {
                            println!("{:?}\t{}", shortcut.name, serde_json::json!(shortcut.risk));
                        }
                    }
                    Response::Run(ActionOutcome::Executed) => println!("Shortcut completed."),
                    Response::Run(ActionOutcome::ConfirmationRequired {
                        action_id,
                        reason,
                        ..
                    }) => {
                        println!("Confirmation required. {reason} Repeat with --confirm-token {action_id}.");
                    }
                }
            }
            match response {
                Response::Run(ActionOutcome::ConfirmationRequired { .. }) => 3,
                _ => 0,
            }
        }
        Err(error) => {
            eprintln!("{}", serde_json::json!({"status": "error", "error": error}));
            1
        }
    }
}

#[cfg(test)]
mod tests;
