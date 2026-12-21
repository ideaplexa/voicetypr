use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::utils::stop_stages::Mark;

use super::failed;
#[cfg(doc)]
use super::paste::pasted;

/// What the probe itself timed, in take order.
#[derive(Clone, Copy, Debug)]
pub(super) struct Timeline {
    /// The hold key's release was injected.
    pub(super) released: Instant,
    /// The keyboard hook reported the release; None where no hook ran.
    pub(super) handler: Option<Instant>,
    /// The stop began: the handler, or the release where no hook ran.
    pub(super) stop_start: Instant,
    pub(super) recorder_stopped: Instant,
    pub(super) normalized: Instant,
    pub(super) queued: Instant,
    pub(super) engine_done: Instant,
    pub(super) written: Instant,
    pub(super) landed: Instant,
    pub(super) settled: Instant,
    /// The paste posted its keys (see [`pasted`]); None where the probe does
    /// not paste.
    pub(super) pasted: Option<bool>,
}

/// One line: milliseconds, 0/1 flags and closed codes.
#[derive(Serialize, Debug, Default, PartialEq)]
pub(super) struct Line {
    pub(super) kind: &'static str,
    pub(super) engine: &'static str,
    pub(super) clip: &'static str,
    pub(super) take: u32,
    pub(super) audio_ms: Option<f64>,
    pub(super) speech_end_ms: Option<f64>,
    pub(super) gap_ms: Option<f64>,
    pub(super) hotkey_to_handler_ms: Option<f64>,
    pub(super) post_roll_ms: Option<f64>,
    pub(super) drain_ms: Option<f64>,
    pub(super) writer_tap_join_ms: Option<f64>,
    pub(super) recorder_stop_ms: Option<f64>,
    pub(super) normalize_read_ms: Option<f64>,
    pub(super) normalize_gain_ms: Option<f64>,
    pub(super) normalize_trim_ms: Option<f64>,
    pub(super) normalize_write_ms: Option<f64>,
    pub(super) normalize_ms: Option<f64>,
    pub(super) queue_ms: Option<f64>,
    pub(super) engine_admission_ms: Option<f64>,
    pub(super) model_load_ms: Option<f64>,
    pub(super) model_cold: Option<u8>,
    pub(super) decode_ms: Option<f64>,
    pub(super) engine_ms: Option<f64>,
    pub(super) writing_ms: Option<f64>,
    pub(super) land_ms: Option<f64>,
    pub(super) pill_settle_ms: Option<f64>,
    pub(super) leading_space_ms: Option<f64>,
    pub(super) clipboard_settle_ms: Option<f64>,
    pub(super) pre_paste_ms: Option<f64>,
    pub(super) sendinput_settle_ms: Option<f64>,
    pub(super) release_to_text_ms: Option<f64>,
    pub(super) release_to_sendinput_ms: Option<f64>,
    pub(super) pasted: Option<u8>,
    pub(super) onnx_threads: Option<u64>,
}

fn ms(from: Instant, to: Instant) -> f64 {
    (to.saturating_duration_since(from).as_secs_f64() * 10_000.0).round() / 10.0
}

pub(super) fn duration_ms(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 10_000.0).round() / 10.0
}

fn span(from: Option<Instant>, to: Option<Instant>) -> Option<f64> {
    Some(ms(from?, to?))
}

struct Marks<'a>(&'a [(Mark, Instant)]);

impl Marks<'_> {
    fn first(&self, mark: Mark) -> Option<Instant> {
        self.0.iter().find(|(m, _)| *m == mark).map(|(_, at)| *at)
    }

    /// The summed time from each `start` to the `end` after it. A `start`
    /// with no `end` before the next `start` (a failed load the next one
    /// replaced) counts up to that next `start`.
    fn total(&self, start: Mark, end: Mark) -> Option<f64> {
        let mut open = None;
        let mut total = None;
        for (mark, at) in self.0 {
            if *mark == start {
                if let Some(from) = open.replace(*at) {
                    total = Some(total.unwrap_or(0.0) + ms(from, *at));
                }
            } else if *mark == end {
                if let Some(from) = open.take() {
                    total = Some(total.unwrap_or(0.0) + ms(from, *at));
                }
            }
        }
        total
    }
}

/// A take's line from the probe's own times and the stage marks.
pub(super) fn take_line(t: &Timeline, marks: &[(Mark, Instant)]) -> Line {
    let marks = Marks(marks);
    let first = |mark| marks.first(mark);
    let model_load_ms = marks.total(Mark::ModelLoadStart, Mark::ModelLoadEnd);
    Line {
        kind: "take",
        hotkey_to_handler_ms: span(Some(t.released), t.handler),
        post_roll_ms: span(first(Mark::StopReceived), first(Mark::PostRollDone)),
        drain_ms: span(first(Mark::PostRollDone), first(Mark::DrainDone)),
        writer_tap_join_ms: span(first(Mark::DrainDone), first(Mark::WriterTapJoined)),
        recorder_stop_ms: Some(ms(t.stop_start, t.recorder_stopped)),
        normalize_read_ms: span(Some(t.recorder_stopped), first(Mark::NormalizeRead)),
        normalize_gain_ms: span(first(Mark::NormalizeRead), first(Mark::NormalizeGain)),
        normalize_trim_ms: span(first(Mark::NormalizeGain), first(Mark::NormalizeTrim)),
        normalize_write_ms: span(first(Mark::NormalizeTrim), Some(t.normalized)),
        normalize_ms: Some(ms(t.recorder_stopped, t.normalized)),
        queue_ms: Some(ms(t.normalized, t.queued)),
        engine_admission_ms: span(Some(t.queued), first(Mark::EngineAdmitted)),
        model_load_ms: Some(model_load_ms.unwrap_or(0.0)),
        model_cold: Some(u8::from(model_load_ms.is_some())),
        decode_ms: marks.total(Mark::DecodeStart, Mark::DecodeEnd),
        engine_ms: Some(ms(t.queued, t.engine_done)),
        writing_ms: Some(ms(t.engine_done, t.written)),
        land_ms: Some(ms(t.written, t.landed)),
        pill_settle_ms: Some(ms(t.landed, t.settled)),
        leading_space_ms: span(
            first(Mark::LeadingSpaceStart),
            first(Mark::LeadingSpaceDone),
        ),
        clipboard_settle_ms: span(
            first(Mark::ClipboardSettleStart),
            first(Mark::ClipboardSettleDone),
        ),
        pre_paste_ms: span(
            first(Mark::ClipboardSettleDone),
            first(Mark::SendInputSettleStart),
        ),
        sendinput_settle_ms: span(first(Mark::SendInputSettleStart), first(Mark::SendInput)),
        release_to_text_ms: Some(ms(t.released, t.written)),
        release_to_sendinput_ms: span(Some(t.released), first(Mark::SendInput)),
        pasted: t.pasted.map(u8::from),
        ..Line::default()
    }
}

/// The CLI file path's decode of the same clip, for the take's ratio.
pub(super) fn cli_line(marks: &[(Mark, Instant)]) -> Line {
    Line {
        kind: "cli",
        decode_ms: Marks(marks).total(Mark::DecodeStart, Mark::DecodeEnd),
        ..Line::default()
    }
}

pub(super) fn append(out: &Path, line: &Line) -> Result<(), String> {
    let json = serde_json::to_string(line).map_err(failed("line"))?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(out)
        .map_err(failed("open --out"))?;
    writeln!(file, "{json}").map_err(failed("write --out"))?;
    println!("{json}");
    Ok(())
}
