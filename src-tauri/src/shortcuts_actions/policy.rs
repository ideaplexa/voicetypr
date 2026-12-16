use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{ActionError, ShortcutRunner};

const RISK_WORDS: &[&str] = &[
    "send", "email", "message", "text", "mail", "post", "tweet", "slack", "delete", "remove",
    "trash", "clear", "purge", "erase", "wipe",
];
const CONFIRMATION_TTL: Duration = Duration::from_secs(300);

pub(super) struct ActionRequest<'a> {
    pub name: &'a str,
    pub intent: ActionIntent,
    pub input: Option<&'a str>,
}

#[derive(Clone, Copy)]
pub(super) enum ActionIntent {
    RunShortcut,
    RunReadOnlyShortcut,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
pub(super) enum ActionRisk {
    #[serde(rename = "safe")]
    ReadOrNavigate,
    #[serde(rename = "requires_confirmation")]
    MutatingOrExternal,
}

pub(super) enum ConfirmationState<'a> {
    Unconfirmed,
    Explicit,
    Token(&'a str),
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum ActionOutcome {
    Executed,
    ConfirmationRequired {
        action_id: String,
        summary: &'static str,
        reason: &'static str,
    },
}

pub(super) fn classify(name: &str, intent: ActionIntent) -> ActionRisk {
    let lowercase = name.to_lowercase();
    if matches!(intent, ActionIntent::RunReadOnlyShortcut)
        && valid_name(name)
        && !RISK_WORDS.iter().any(|word| lowercase.contains(word))
    {
        ActionRisk::ReadOrNavigate
    } else {
        ActionRisk::MutatingOrExternal
    }
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name.trim() == name
        && !name.chars().any(char::is_control)
        // The native CLI accepts identifiers as well as names.
        && Uuid::parse_str(name).is_err()
}

pub(super) fn route(
    runner: &impl ShortcutRunner,
    request: &ActionRequest<'_>,
    confirmation: ConfirmationState<'_>,
    token_dir: &Path,
) -> Result<ActionOutcome, ActionError> {
    if !valid_name(request.name) {
        return Err(ActionError::InvalidName);
    }
    let installed = runner.list()?;
    let mut matching = installed.iter().filter(|name| *name == request.name);
    if matching.next().is_none() {
        return Err(ActionError::MissingShortcut);
    }
    if matching.next().is_some() {
        return Err(ActionError::AmbiguousShortcut);
    }

    match confirmation {
        ConfirmationState::Token(token) => consume(token_dir, request, token)?,
        ConfirmationState::Unconfirmed
            if classify(request.name, request.intent) == ActionRisk::MutatingOrExternal =>
        {
            return Ok(ActionOutcome::ConfirmationRequired {
                action_id: issue(token_dir, request)?.to_string(),
                summary: "Run the named macOS Shortcut",
                reason: "The shortcut may send, delete, or perform an unverified action.",
            });
        }
        ConfirmationState::Explicit | ConfirmationState::Unconfirmed => {}
    }
    runner.run(request.name, request.input)?;
    Ok(ActionOutcome::Executed)
}

fn token_path(dir: &Path, id: Uuid) -> std::path::PathBuf {
    dir.join(format!("voicetypr-action-{id}"))
}

fn binding(request: &ActionRequest<'_>, id: Uuid) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(id.as_bytes());
    hash.update((request.name.len() as u64).to_le_bytes());
    hash.update(request.name.as_bytes());
    hash.update([u8::from(request.input.is_some())]);
    hash.update(request.input.unwrap_or_default().as_bytes());
    hash.finalize().into()
}

fn issue(dir: &Path, request: &ActionRequest<'_>) -> Result<Uuid, ActionError> {
    let id = Uuid::new_v4();
    let mut record = tempfile::NamedTempFile::new_in(dir).map_err(|_| ActionError::TokenStorage)?;
    record
        .write_all(&binding(request, id))
        .map_err(|_| ActionError::TokenStorage)?;
    record
        .persist_noclobber(token_path(dir, id))
        .map_err(|_| ActionError::TokenStorage)?;
    Ok(id)
}

fn consume(dir: &Path, request: &ActionRequest<'_>, token: &str) -> Result<(), ActionError> {
    let id = Uuid::parse_str(token).map_err(|_| ActionError::InvalidToken)?;
    let path = token_path(dir, id);
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options.open(&path).map_err(|_| ActionError::InvalidToken)?;
    file.try_lock().map_err(|_| ActionError::InvalidToken)?;
    let metadata = file.metadata().map_err(|_| ActionError::InvalidToken)?;
    if !metadata.is_file() || metadata.len() != 32 {
        return Err(ActionError::InvalidToken);
    }
    let age = metadata
        .modified()
        .and_then(|modified| modified.elapsed().map_err(std::io::Error::other))
        .map_err(|_| ActionError::InvalidToken)?;
    if age >= CONFIRMATION_TTL {
        let _ = std::fs::remove_file(path);
        return Err(ActionError::InvalidToken);
    }
    let mut stored = [0; 32];
    file.read_exact(&mut stored)
        .map_err(|_| ActionError::InvalidToken)?;
    if stored != binding(request, id) {
        return Err(ActionError::InvalidToken);
    }
    // Clear the record while holding the lock so other processes that already
    // opened it also see that the token has been consumed.
    file.set_len(0).map_err(|_| ActionError::InvalidToken)?;
    drop(file);
    let _ = std::fs::remove_file(path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn expired_confirmation_cannot_be_consumed() {
        let dir = tempfile::tempdir().unwrap();
        let request = ActionRequest {
            name: "Send Report",
            intent: ActionIntent::RunShortcut,
            input: Some("private"),
        };
        let id = issue(dir.path(), &request).unwrap();
        let path = token_path(dir.path(), id);
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - CONFIRMATION_TTL)
            .unwrap();
        drop(file);
        assert_eq!(
            consume(dir.path(), &request, &id.to_string()),
            Err(ActionError::InvalidToken)
        );
        assert!(!path.exists());
    }

    #[test]
    fn concurrent_confirmation_has_one_winner() {
        let dir = tempfile::tempdir().unwrap();
        let request = ActionRequest {
            name: "Send Report",
            intent: ActionIntent::RunShortcut,
            input: Some("private"),
        };
        let id = issue(dir.path(), &request).unwrap().to_string();
        let start = std::sync::Barrier::new(2);
        let consume_once = || {
            start.wait();
            consume(dir.path(), &request, &id)
        };
        let results = std::thread::scope(|scope| {
            let first = scope.spawn(consume_once);
            [consume_once(), first.join().unwrap()]
        });
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    }
}
