//! Hidden `return-probe`: an older take's return to its field, run on real
//! hardware with no microphone, transcript, licence or queue. It captures the
//! focused field exactly as a take does at its start, waits while the driver
//! moves focus elsewhere, then lands a fixed marker through the same
//! `insertion::return_to_field` entry the queue calls, and appends one JSON
//! line to `--out`: route codes only, no app name, title or field text.
//! Runs before any app setup: no tray app, no single-instance lock.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Args;
use serde::Serialize;

use crate::insertion::return_to_field::{self, Field, Landing, Take};
use crate::insertion::voice_keys;
use crate::recording::queue::{verdict, HeldReason, Verdict};

/// The product restores the user's clipboard on a timer after a paste; the
/// probe stays until it has run, since exiting would cancel it.
const RESTORE_RUNS: Duration = Duration::from_millis(800);

#[derive(Args, Debug, Clone)]
pub(crate) struct ReturnProbeArgs {
    /// Seconds to wait after the capture while the driver moves focus elsewhere.
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u64).range(0..=120))]
    wait: u64,
    /// File to append the run's one JSON line to.
    #[arg(long)]
    out: PathBuf,
    /// The marker's number: the probe lands `VT-PROBE-<id>`.
    #[arg(long, default_value_t = 1)]
    id: u32,
}

/// A probe is no take: never cancelled, the mic free. It has no key watcher,
/// so its driver must not type while it runs.
struct Probe;

impl Take for Probe {
    fn aborted(&self) -> bool {
        false
    }
    fn mic_busy(&self) -> bool {
        false
    }
    fn keys_watched(&self) -> bool {
        true
    }
    fn commit_write(&self) -> bool {
        true
    }
    fn uncommit_write(&self) {}
}

/// The run's one line. Only our own marker is ever typed; nothing else about
/// the field is read into it.
#[derive(Serialize, Debug, PartialEq)]
struct Line {
    /// The queue's route code (`written`, `returned via setfocus`, ...).
    route: &'static str,
    /// The field was confirmed: focused on read-back, or the write measured.
    read_back: bool,
    /// `field`, `given_back` (where the driver left focus) or `elsewhere`.
    focus_ended: &'static str,
    /// What the marker's paste did: `posted`, `left_on_clipboard`,
    /// `held_at_key`, `no_permission`, `failed`, `written` (straight
    /// write, no paste), `none` (held), or `skipped` (macOS, see [`paste`]).
    pasted: &'static str,
    /// A field was captured at the start.
    captured: bool,
    elapsed_ms: u64,
}

fn focus_ended(on_field: bool, given_back: bool) -> &'static str {
    if on_field {
        "field"
    } else if given_back {
        "given_back"
    } else {
        "elsewhere"
    }
}

fn read_back(landing: &Landing) -> bool {
    matches!(
        landing,
        Landing::Written { .. } | Landing::Returned(_) | Landing::AsBefore(None)
    )
}

pub(crate) fn run(args: &ReturnProbeArgs) -> Result<(), String> {
    let (field, start_window) = return_to_field::capture(voice_keys::frontmost);
    std::thread::sleep(Duration::from_secs(args.wait));
    // Where the driver left focus, to tell a give-back from staying elsewhere.
    let (elsewhere, _) = return_to_field::capture(|| Some(()));
    let marker = format!("VT-PROBE-{}", args.id);
    let field = field.map(Arc::new);
    // The queue's window check for an older take (`destination_verdict`).
    let window = || {
        verdict(
            false,
            start_window.as_ref(),
            voice_keys::frontmost().as_ref(),
            voice_keys::window_exists,
        )
    };
    let started = Instant::now();
    let held: Option<HeldReason> = match window() {
        Verdict::Paste => None,
        Verdict::Hold(reason) => Some(reason),
    };
    let landing = match &field {
        Some(field) => tauri::async_runtime::block_on(return_to_field::land_field(
            Arc::new(Probe),
            field.clone(),
            held,
            &marker,
        )),
        None => Landing::AsBefore(held),
    };
    let route = return_to_field::route_code(&landing);
    let confirmed = read_back(&landing);
    let pasted = match landing {
        Landing::Returned(give_back) => {
            let pasted = paste(&marker, field.as_deref(), &window);
            tauri::async_runtime::block_on(give_back.finish(pasted == "posted"));
            pasted
        }
        Landing::AsBefore(None) => paste(&marker, field.as_deref(), &window),
        Landing::Written { .. } => "written",
        Landing::AsBefore(Some(_)) | Landing::Discarded => "none",
    };
    if pasted == "posted" {
        std::thread::sleep(RESTORE_RUNS);
    }
    let line = Line {
        route,
        read_back: confirmed,
        focus_ended: focus_ended(
            field.as_ref().is_some_and(|field| field.has_focus()),
            elsewhere.as_ref().is_some_and(Field::has_focus),
        ),
        pasted,
        captured: field.is_some(),
        elapsed_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
    };
    let json = serde_json::to_string(&line).map_err(|e| e.to_string())?;
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&args.out)
        .map_err(|e| format!("Could not open --out: {e}"))?;
    writeln!(out, "{json}").map_err(|e| format!("Could not write --out: {e}"))?;
    println!("{json}");
    Ok(())
}

/// The marker's paste, through the product's clipboard paste with the
/// queue's last check at the key (`commit_delivery` for an older take).
#[cfg(target_os = "windows")]
fn paste(marker: &str, field: Option<&Field>, window: &dyn Fn() -> Verdict) -> &'static str {
    use crate::commands::text::PasteOutcome;
    let commit = || return_to_field::at_key(field, window()).into();
    match crate::commands::text::paste_without_app(marker.to_owned(), &commit) {
        Ok(Ok(PasteOutcome::Pasted)) => "posted",
        Ok(Ok(PasteOutcome::LeftInClipboard)) => "left_on_clipboard",
        Ok(Ok(PasteOutcome::NoPermission)) => "no_permission",
        Ok(Err(_)) => "held_at_key",
        Err(_) => "failed",
    }
}

/// On macOS the product's paste is only posted after a native-menu check on
/// the running app's main thread, so with no app it would leave the marker on
/// the clipboard: the probe types nothing and proves the focus round trip.
#[cfg(not(target_os = "windows"))]
fn paste(_: &str, _: Option<&Field>, _: &dyn Fn() -> Verdict) -> &'static str {
    "skipped"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_holds_route_codes_and_flags_only() {
        let line = Line {
            route: "returned via setfocus",
            read_back: true,
            focus_ended: focus_ended(false, true),
            pasted: "posted",
            captured: true,
            elapsed_ms: 1_240,
        };
        let value: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&line).unwrap()).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "captured",
                "elapsed_ms",
                "focus_ended",
                "pasted",
                "read_back",
                "route"
            ]
        );
        assert_eq!(value["route"], "returned via setfocus");
        assert_eq!(value["focus_ended"], "given_back");
        assert_eq!(value["elapsed_ms"], 1_240);
    }

    #[test]
    fn focus_ends_on_the_field_given_back_or_elsewhere() {
        assert_eq!(focus_ended(true, false), "field");
        assert_eq!(focus_ended(true, true), "field");
        assert_eq!(focus_ended(false, true), "given_back");
        assert_eq!(focus_ended(false, false), "elsewhere");
    }

    #[test]
    fn only_a_confirmed_field_counts_as_read_back() {
        assert!(read_back(&Landing::Written { ms: 3 }));
        assert!(read_back(&Landing::AsBefore(None)));
        assert!(!read_back(&Landing::AsBefore(Some(HeldReason::NotInFront))));
        assert!(!read_back(&Landing::AsBefore(Some(
            HeldReason::WindowClosed
        ))));
        assert!(!read_back(&Landing::Discarded));
    }
}
