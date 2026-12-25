//! Direct voice delivery: encode a take as a private file and paste that file.
//!
//! This path never sends audio to a recognizer. The file stays for the short
//! `audio-clips` sweep TTL because file paste is reference-based and targets
//! read it asynchronously after the paste shortcut returns.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use tauri::Manager;

use crate::commands::text::{Insertion, InsertionGuard, PasteError, PasteOutcome};
use crate::insertion::send::{self, SendRequest};
use crate::recording::kept::{protect_path, ProtectedPath};
use crate::recording::queue::{Commit, HeldReason};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(any(target_os = "windows", test))]
mod windows_tx;

const AUDIO_CLIP_DIR: &str = "audio-clips";
const CLIP_PREFIX: &str = "audio-clip-";
const CLIPBOARD_SETTLE_DELAY: Duration = Duration::from_millis(25);
const CLIPBOARD_RESTORE_GRACE: Duration = Duration::from_millis(1_500);

pub(crate) struct EncodedClip {
    path: PathBuf,
    persist: bool,
    _lease: ProtectedPath,
}

impl EncodedClip {
    fn new(path: PathBuf) -> Self {
        let lease = protect_path(&path);
        Self {
            path,
            persist: false,
            _lease: lease,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Paste is reference-based: once the file representation reached the
    /// clipboard, mark the backing file to survive drop for the privacy
    /// sweep's short TTL while keeping the active lease alive until the
    /// worker finishes.
    pub(crate) fn mark_referenced(&mut self) {
        self.persist = true;
    }
}

impl Drop for EncodedClip {
    fn drop(&mut self) {
        if !self.persist {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn clip_stem() -> String {
    let stamp = chrono::Local::now().format("%Y%m%d%H%M%S%3f");
    let id = uuid::Uuid::new_v4().simple().to_string();
    format!("{CLIP_PREFIX}{stamp}_{}", &id[..8])
}

fn available_clip_path(dir: &Path, extension: &str) -> Result<PathBuf, String> {
    for _ in 0..16 {
        let path = dir.join(format!("{}.{extension}", clip_stem()));
        if !path.exists() {
            return Ok(path);
        }
    }
    Err("Audio clip storage unavailable".to_string())
}

fn private_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// Normalize and copy the canonical 16 kHz mono WAV so every platform and AI
/// app composer (including Gemini, Claude, and ChatGPT) attaches the clip
/// without a lossy conversion subprocess.
fn encode_wav(input: &Path, dir: &Path) -> Result<EncodedClip, String> {
    let output = available_clip_path(dir, "wav")?;
    crate::audio::decode::normalize_to_wav(input, &output)
        .map_err(|_| "Audio clip could not be prepared".to_string())?;
    private_file(&output);
    Ok(EncodedClip::new(output))
}

pub(crate) fn encode(input: &Path, app_data: &Path) -> Result<EncodedClip, String> {
    let dir = app_data.join(AUDIO_CLIP_DIR);
    crate::recording::file_jobs::private_directory(&dir)
        .map_err(|_| "Audio clip storage unavailable".to_string())?;
    encode_wav(input, &dir)
}

pub(crate) struct AudioClipInsertion {
    pub insertion: Insertion,
}

fn post_paste_shortcut(
    app: &tauri::AppHandle,
    has_permission: bool,
    current: &dyn Fn() -> Result<(), String>,
    owns: &dyn Fn() -> bool,
    posted: &dyn Fn(),
    generation: u64,
) -> PasteOutcome {
    if keytrigger::backend::secure_input_enabled() {
        crate::commands::dictation_telemetry::paste_blocked(
            generation,
            crate::insertion::menu_tracking::PasteBlock::SecureInput,
        );
        return PasteOutcome::LeftInClipboard;
    }
    if !has_permission {
        return PasteOutcome::NoPermission;
    }
    let paste_current = || {
        current()?;
        if keytrigger::backend::secure_input_enabled() {
            return Err("Secure Input is on".to_string());
        }
        // Last: committing delivery above can take long enough for a copy.
        if !owns() {
            return Err("Clipboard changed before paste".to_string());
        }
        Ok(())
    };
    let probes = std::cell::Cell::new(0u8);
    let blocked = std::cell::Cell::new(None::<crate::insertion::menu_tracking::PasteBlock>);
    crate::insertion::menu_tracking::dispatch_if_ready(
        || {
            probes.set(probes.get().saturating_add(1));
            let block = if keytrigger::backend::secure_input_enabled() {
                Some(crate::insertion::menu_tracking::PasteBlock::SecureInput)
            } else {
                crate::insertion::menu_tracking::paste_block(Some(app))
            };
            blocked.set(block);
            block.is_none()
        },
        || {
            #[cfg(target_os = "macos")]
            {
                crate::commands::text::paste_with_fallback(
                    &paste_current,
                    &paste_current,
                    |_, at_key| {
                        crate::commands::text::paste_mac(at_key, None)
                            .map(|()| PasteOutcome::Pasted)
                    },
                    crate::commands::text::try_paste_with_applescript,
                    posted,
                )
            }
            #[cfg(target_os = "windows")]
            {
                // `Ok` means keys went in, even a partial `LeftInClipboard`;
                // `Err` is a refusal or a failure that posted no paste.
                match crate::commands::text::paste_windows(&paste_current, None) {
                    Ok(outcome) => {
                        posted();
                        outcome
                    }
                    Err(_) => PasteOutcome::LeftInClipboard,
                }
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                let _ = (paste_current, posted);
                PasteOutcome::LeftInClipboard
            }
        },
    )
    .unwrap_or_else(|| {
        if let Some(block) = blocked.get() {
            crate::commands::dictation_telemetry::paste_blocked(generation, block);
        }
        PasteOutcome::LeftInClipboard
    })
}

trait ClipboardRestore: Send {
    /// Whether the clipboard still holds the clip this placed.
    fn owns(&self) -> bool;
    /// Put the previous contents back, never over a newer copy.
    fn restore(self: Box<Self>) -> bool;
}

/// `on_published` runs once the clipboard may reference `path`, which on
/// Windows includes some failures.
#[cfg(target_os = "macos")]
fn place_file(
    path: &Path,
    current: &dyn Fn() -> Result<(), String>,
    on_published: &mut dyn FnMut(),
) -> Result<Box<dyn ClipboardRestore>, String> {
    let clipboard = macos::place_file(path, current)?;
    on_published();
    Ok(clipboard)
}

#[cfg(target_os = "windows")]
fn place_file(
    path: &Path,
    current: &dyn Fn() -> Result<(), String>,
    on_published: &mut dyn FnMut(),
) -> Result<Box<dyn ClipboardRestore>, String> {
    windows::place_file(path, current, on_published)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn place_file(
    _path: &Path,
    _current: &dyn Fn() -> Result<(), String>,
    _on_published: &mut dyn FnMut(),
) -> Result<Box<dyn ClipboardRestore>, String> {
    Err("Audio clip paste is not supported on this platform".to_string())
}

/// Judge a take after its paste attempt: what to report, and whether the
/// user's clipboard comes back now. A confirmed paste restores after its own
/// grace. A take left for a manual paste keeps the clip on the clipboard. Once
/// the key may have gone, an error reads as an uncertain paste and nothing is
/// restored at once, since the target may still be reading the clip.
fn settle_audio_clip(
    outcome: PasteOutcome,
    held: Option<HeldReason>,
    cancelled: bool,
    may_have_posted: bool,
    owned: impl FnOnce() -> bool,
) -> (Result<Result<PasteOutcome, HeldReason>, String>, bool) {
    if outcome == PasteOutcome::Pasted {
        return (Ok(Ok(outcome)), false);
    }
    if let Some(reason) = held.filter(|_| !may_have_posted) {
        return (Ok(Err(reason)), true);
    }
    if cancelled {
        return (Err("Dictation discarded".to_string()), !may_have_posted);
    }
    if !owned() {
        let when = if may_have_posted { "after" } else { "before" };
        return (Err(format!("Clipboard changed {when} paste")), false);
    }
    (Ok(Ok(outcome)), false)
}

/// A take whose key may have gone is an uncertain paste, never a discard,
/// even when a cancel also landed.
fn map_clip_error(may_have_posted: bool, discarded: bool) -> PasteError {
    if discarded && !may_have_posted {
        PasteError::Discarded
    } else {
        PasteError::Failed
    }
}

/// Paste a take's audio file. Every non-held outcome is presented as the
/// audio-clip paste receipt; no path or audio ever enters feedback or logs.
///
/// Ownership of `clip` moves into the blocking worker so aborting this async
/// task on cancellation can never unlink the file while the worker is placing
/// it on the clipboard or posting paste.
pub(crate) async fn paste_dictation_clip(
    app: tauri::AppHandle,
    mut clip: EncodedClip,
    generation: u64,
    send_request: SendRequest,
) -> AudioClipInsertion {
    let guard = match InsertionGuard::acquire(Some(generation), None).await {
        Ok(guard) => std::sync::Arc::new(guard),
        Err(error) => {
            super::super::commands::pill_feedback::hide_after_failed_delivery(&app, generation);
            return AudioClipInsertion {
                insertion: Insertion {
                    result: Err(error),
                    may_have_posted: false,
                },
            };
        }
    };
    let update_delivery = match app
        .state::<crate::AppState>()
        .update_handoff
        .admit_clipboard()
    {
        Ok(delivery) => delivery,
        Err(_) => {
            super::super::commands::pill_feedback::hide_after_failed_delivery(&app, generation);
            return AudioClipInsertion {
                insertion: Insertion {
                    result: Err(PasteError::Busy),
                    may_have_posted: false,
                },
            };
        }
    };
    #[cfg(target_os = "macos")]
    let has_permission = crate::commands::permissions::check_accessibility_permission(app.clone())
        .await
        .unwrap_or_default();
    #[cfg(not(target_os = "macos"))]
    let has_permission = true;

    let outcome_app = app.clone();
    let state_app = app.clone();
    let enter_app = app.clone();
    let guard_for_worker = guard.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _update_delivery = update_delivery;
        let wants_enter = matches!(send_request, SendRequest::Enter { .. });
        let before_paste = wants_enter.then(crate::insertion::voice_keys::before_paste);
        let in_take_app = match (&send_request, &before_paste) {
            (SendRequest::Enter { app_name, .. }, Some(before)) => {
                send::is_take_app(app_name, before)
            }
            _ => false,
        };
        let held_at_key = std::cell::Cell::new(None::<HeldReason>);
        let current = || {
            let state = state_app.state::<crate::AppState>();
            let commit = crate::commands::audio::persist_if_current(&state, generation, || {
                crate::recording::queue::commit_delivery(generation)
            })
            .ok_or_else(|| "Dictation discarded".to_string())?;
            match commit {
                Commit::Paste => Ok(()),
                Commit::Hold(reason) => {
                    held_at_key.set(Some(reason));
                    Err("Held at the paste".to_string())
                }
                Commit::Cancelled | Commit::Rejudge => Err("Dictation discarded".to_string()),
            }
        };

        if let Err(error) = current() {
            return match held_at_key.take() {
                Some(reason) => Ok(Err(reason)),
                None => Err(error),
            };
        }
        let path = clip.path().to_owned();
        // Retain the backing file the moment the clipboard references it,
        // while keeping `clip`'s active lease alive until exit.
        let placed = place_file(&path, &current, &mut || clip.mark_referenced());
        let clipboard = match placed {
            Ok(clipboard) => clipboard,
            Err(error) => {
                return match held_at_key.take() {
                    Some(reason) => Ok(Err(reason)),
                    None => Err(error),
                };
            }
        };
        thread::sleep(CLIPBOARD_SETTLE_DELAY);
        let outcome = post_paste_shortcut(
            &enter_app,
            has_permission,
            &current,
            &|| clipboard.owns(),
            // At the key, so a failed check after it cannot lose the evidence.
            &|| {
                guard_for_worker
                    .posted
                    .store(true, std::sync::atomic::Ordering::Release)
            },
            generation,
        );
        // Not `current`: that would commit the delivery again.
        let cancelled = crate::commands::audio::persist_if_current(
            &state_app.state::<crate::AppState>(),
            generation,
            || (),
        )
        .is_none();
        let (settled, restore_now) = settle_audio_clip(
            outcome,
            held_at_key.take(),
            cancelled,
            guard_for_worker
                .posted
                .load(std::sync::atomic::Ordering::Acquire),
            || clipboard.owns(),
        );
        if outcome == PasteOutcome::Pasted {
            if let (Some(before), Some(app)) = (before_paste.as_ref(), Some(&enter_app)) {
                let start_app = || send::has_start_app(generation);
                let sent = crate::commands::text::press_enter_after_paste(
                    app,
                    outcome,
                    &send_request,
                    in_take_app,
                    before,
                    &current,
                    &start_app,
                );
                if let Some(Err(reason)) = sent {
                    crate::outcome::present(
                        app,
                        crate::outcome::Scope::take(generation),
                        crate::outcome::Outcome::Note(crate::outcome::Note::SendSkipped { reason }),
                    );
                }
            }
            thread::sleep(CLIPBOARD_RESTORE_GRACE);
            clipboard.restore();
        } else if restore_now {
            clipboard.restore();
        }
        settled
    })
    .await;

    let outcome = match result {
        Ok(Ok(values)) => values,
        Ok(Err(error)) => {
            let state = app.state::<crate::AppState>();
            let may_have_posted = guard.posted.load(std::sync::atomic::Ordering::Acquire);
            let discarded = crate::commands::audio::delivery_aborted(
                state.is_take_cancelled(generation),
                generation,
            );
            let mapped = map_clip_error(may_have_posted, discarded);
            if mapped == PasteError::Failed {
                log::error!("Failed to insert audio clip: {error}");
            }
            super::super::commands::pill_feedback::hide_after_failed_delivery(&app, generation);
            return AudioClipInsertion {
                insertion: Insertion {
                    result: Err(mapped),
                    may_have_posted,
                },
            };
        }
        Err(_) => {
            super::super::commands::pill_feedback::hide_after_failed_delivery(&app, generation);
            return AudioClipInsertion {
                insertion: Insertion {
                    result: Err(PasteError::Failed),
                    may_have_posted: guard.posted.load(std::sync::atomic::Ordering::Acquire),
                },
            };
        }
    };

    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(reason) => {
            return AudioClipInsertion {
                insertion: Insertion {
                    result: Ok(crate::commands::text::Inserted::Held(reason)),
                    may_have_posted: false,
                },
            };
        }
    };
    crate::outcome::present(
        &outcome_app,
        crate::outcome::Scope::take(generation),
        crate::outcome::Outcome::Delivered(crate::outcome::Delivered::AudioClip { paste: outcome }),
    );
    AudioClipInsertion {
        insertion: Insertion {
            result: Ok(match outcome {
                PasteOutcome::Pasted => crate::commands::text::Inserted::Posted,
                PasteOutcome::LeftInClipboard => crate::commands::text::Inserted::Copied,
                PasteOutcome::NoPermission => crate::commands::text::Inserted::NoPermission,
            }),
            may_have_posted: guard.posted.load(std::sync::atomic::Ordering::Acquire),
        },
    }
}

#[cfg(test)]
mod settle_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_clip_names_match_the_owned_sweep_shape() {
        let stem = clip_stem();
        assert!(stem.starts_with(CLIP_PREFIX));
        let rest = &stem[CLIP_PREFIX.len()..];
        let (stamp, id) = rest.split_once('_').unwrap();
        assert_eq!(stamp.len(), 17);
        assert!(stamp.bytes().all(|byte| byte.is_ascii_digit()));
        assert_eq!(id.len(), 8);
        assert!(id.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn wav_encoding_uses_the_owned_name_and_private_permissions() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("input.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&input, spec).unwrap();
        writer.write_sample(0i16).unwrap();
        writer.finalize().unwrap();

        let clip = encode(&input, root.path()).unwrap();
        assert_eq!(
            clip.path().parent().and_then(|p| p.file_name()),
            Some(std::ffi::OsStr::new(AUDIO_CLIP_DIR))
        );
        let name = clip.path().file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with(CLIP_PREFIX));
        assert!(name.ends_with(".wav"));
        assert_eq!(
            std::fs::metadata(clip.path()).unwrap().len(),
            std::fs::metadata(&input).unwrap().len()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(clip.path()).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let path = clip.path().to_owned();
        drop(clip);
        assert!(!path.exists(), "unpublished clips are cleaned up");
    }
}
