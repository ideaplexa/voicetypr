//! Hidden `stop-probe`: dictation takes on real Windows input and output with
//! no microphone, timed stage by stage from the hold key's release to the
//! paste. A pinned public clip goes through the recorder's own processing
//! closure at real-time pace (writer, tap, post-roll, drain); a real keyboard
//! hook hears the hold key's release; then the take runs the desktop stop's
//! own pieces in order (queue, normalizer, engine, writing, landing, clipboard
//! paste) into whatever field has focus. Appends one JSON line per take to
//! `--out`: numbers and closed codes only, never text.
//!
//! No licence is checked, so it only takes the pinned clips in [`CLIPS`]. It
//! runs the desktop stop's pieces, not `stop_take`: the pill, windows and
//! engine host that drives are not set up in a CLI process.

mod args;
mod clip;
mod engine;
mod files;
mod hold;
mod paste;
mod runner;
mod timeline;

#[cfg(test)]
mod capture_tests;
#[cfg(test)]
mod tests;

pub(crate) use args::StopProbeArgs;
pub(crate) use runner::run;

#[cfg(doc)]
pub(super) use clip::CLIPS;

/// A closed error for `stage`: the probe's errors carry no path or text.
fn failed<E>(stage: &'static str) -> impl FnOnce(E) -> String {
    move |_| format!("stop-probe: {stage} failed")
}
