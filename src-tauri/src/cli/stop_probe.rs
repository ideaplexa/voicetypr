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

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::Args;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager};

use crate::audio::file_feed::{FileFeed, FEED_RATE as PROBE_RATE};
use crate::audio::recorder::{
    wait_for_readiness, AudioRecorder, CaptureInterrupt, RecordingReadiness, STOP_POST_ROLL,
};
use crate::audio::silence_detector::VOICE_RMS_THRESHOLD;
use crate::utils::stop_stages::{self, Mark};

const CLIP_RATE: u32 = 16_000;
/// A rest between takes, as between two dictations.
const BETWEEN_TAKES: Duration = Duration::from_secs(1);

/// The clips this probe may transcribe, by SHA-256 of the file: FLEURS
/// (Google, CC-BY-4.0) en_us test, dataset revision
/// 70bb2e84b976b7e960aa89f1c648e09c59f894dd. The stop-stage-rows job in
/// native-ci.yml fetches them and checks these hashes.
const CLIPS: [(&str, &str); 2] = [
    (
        "3f5da619b6c23ce9c2759ef51efc362969d2c88831f04784ac175158fde153a9",
        "fleurs-en-5s",
    ),
    (
        "6dc676eae80109d088233f838226d4164f76befd8aafc772e1a6cb9eaa0d31df",
        "fleurs-en-30s",
    ),
];

#[derive(Args, Debug, Clone)]
pub(crate) struct StopProbeArgs {
    /// One of the pinned CI clips (16 kHz mono WAV).
    #[arg(long)]
    wav: PathBuf,
    /// whisper or parakeet. Repeat it for a sequence of takes in one process.
    #[arg(long = "engine", required = true)]
    engines: Vec<String>,
    /// Runs of the engine sequence.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=20))]
    takes: u32,
    /// Release the hold key this long after the clip's last speech.
    #[arg(long, default_value_t = 300, value_parser = clap::value_parser!(u64).range(0..=5_000))]
    gap_ms: u64,
    /// Intra-op threads for the Windows Parakeet ONNX session.
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..=64))]
    onnx_threads: Option<u16>,
    /// After the takes, decode the clip once per engine through the CLI's file path.
    #[arg(long)]
    cli_decode: bool,
    /// Download a missing model first, through the app's own pinned download.
    #[arg(long)]
    download: bool,
    /// File to append the JSON lines to.
    #[arg(long)]
    out: PathBuf,
}

fn engine_code(engine: &str) -> Result<&'static str, String> {
    match engine {
        "whisper" => Ok("whisper"),
        "parakeet" => Ok("parakeet"),
        _ => Err("--engine must be whisper or parakeet".into()),
    }
}

/// Whisper Base (English) on the CPU, Parakeet TDT V3 on ONNX Runtime.
fn model_for(engine: &str) -> &'static str {
    if engine == "whisper" {
        "base.en"
    } else {
        "parakeet-tdt-0.6b-v3"
    }
}

/// The clip's code, when the file is one of [`CLIPS`].
fn pinned_clip(bytes: &[u8]) -> Option<&'static str> {
    let hash = hex::encode(Sha256::digest(bytes));
    CLIPS
        .iter()
        .find(|(pinned, _)| *pinned == hash)
        .map(|(_, code)| *code)
}

struct Clip {
    code: &'static str,
    /// The checked file: everything after the check reads these bytes.
    bytes: Vec<u8>,
    samples: Vec<f32>,
    speech_end: Duration,
}

impl Clip {
    fn duration(&self) -> Duration {
        Duration::from_secs_f64(self.samples.len() as f64 / f64::from(CLIP_RATE))
    }
}

fn read_clip(path: &Path) -> Result<Clip, String> {
    let bytes = std::fs::read(path).map_err(failed("clip read"))?;
    let code = pinned_clip(&bytes).ok_or("stop-probe only takes the pinned CI clips")?;
    let mut reader =
        hound::WavReader::new(std::io::Cursor::new(&bytes)).map_err(failed("clip read"))?;
    let spec = reader.spec();
    if spec.sample_rate != CLIP_RATE || spec.channels != 1 {
        return Err("the clip must be 16 kHz mono".into());
    }
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<Vec<_>, _>>(),
        hound::SampleFormat::Int => {
            let scale = (1u64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|sample| sample as f32 / scale))
                .collect()
        }
    }
    .map_err(failed("clip read"))?;
    let speech_end = speech_end(&samples).ok_or("the clip has no speech")?;
    Ok(Clip {
        code,
        bytes,
        samples,
        speech_end,
    })
}

/// The end of the last 20 ms window at or above the app's voice level.
fn speech_end(samples: &[f32]) -> Option<Duration> {
    let window = CLIP_RATE as usize / 50;
    let last = samples.chunks(window).rposition(|chunk| {
        let power = chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len() as f32;
        power.sqrt() >= VOICE_RMS_THRESHOLD
    })?;
    let end = ((last + 1) * window).min(samples.len());
    Some(Duration::from_secs_f64(end as f64 / f64::from(CLIP_RATE)))
}

/// The clip as a 48 kHz device delivers it (linear interpolation).
fn to_device_rate(samples: &[f32]) -> Vec<f32> {
    let factor = (PROBE_RATE / CLIP_RATE) as usize;
    let mut out = Vec::with_capacity(samples.len() * factor);
    for (i, &sample) in samples.iter().enumerate() {
        let next = samples.get(i + 1).copied().unwrap_or(sample);
        for step in 0..factor {
            out.push(sample + (next - sample) * step as f32 / factor as f32);
        }
    }
    out
}

/// What the probe itself timed, in take order.
#[derive(Clone, Copy, Debug)]
struct Timeline {
    /// The hold key's release was injected.
    released: Instant,
    /// The keyboard hook reported the release; None where no hook ran.
    handler: Option<Instant>,
    /// The stop began: the handler, or the release where no hook ran.
    stop_start: Instant,
    recorder_stopped: Instant,
    normalized: Instant,
    queued: Instant,
    engine_done: Instant,
    written: Instant,
    landed: Instant,
    settled: Instant,
    /// The paste posted its keys (see [`pasted`]); None where the probe does
    /// not paste.
    pasted: Option<bool>,
}

/// One line: milliseconds, 0/1 flags and closed codes.
#[derive(Serialize, Debug, Default, PartialEq)]
struct Line {
    kind: &'static str,
    engine: &'static str,
    clip: &'static str,
    take: u32,
    audio_ms: Option<f64>,
    speech_end_ms: Option<f64>,
    gap_ms: Option<f64>,
    hotkey_to_handler_ms: Option<f64>,
    post_roll_ms: Option<f64>,
    drain_ms: Option<f64>,
    writer_tap_join_ms: Option<f64>,
    recorder_stop_ms: Option<f64>,
    normalize_read_ms: Option<f64>,
    normalize_gain_ms: Option<f64>,
    normalize_trim_ms: Option<f64>,
    normalize_write_ms: Option<f64>,
    normalize_ms: Option<f64>,
    queue_ms: Option<f64>,
    engine_admission_ms: Option<f64>,
    model_load_ms: Option<f64>,
    model_cold: Option<u8>,
    decode_ms: Option<f64>,
    engine_ms: Option<f64>,
    writing_ms: Option<f64>,
    land_ms: Option<f64>,
    pill_settle_ms: Option<f64>,
    leading_space_ms: Option<f64>,
    clipboard_settle_ms: Option<f64>,
    pre_paste_ms: Option<f64>,
    sendinput_settle_ms: Option<f64>,
    release_to_text_ms: Option<f64>,
    release_to_sendinput_ms: Option<f64>,
    pasted: Option<u8>,
    onnx_threads: Option<u64>,
}

fn ms(from: Instant, to: Instant) -> f64 {
    (to.saturating_duration_since(from).as_secs_f64() * 10_000.0).round() / 10.0
}

fn duration_ms(duration: Duration) -> f64 {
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
fn take_line(t: &Timeline, marks: &[(Mark, Instant)]) -> Line {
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
fn cli_line(marks: &[(Mark, Instant)]) -> Line {
    Line {
        kind: "cli",
        decode_ms: Marks(marks).total(Mark::DecodeStart, Mark::DecodeEnd),
        ..Line::default()
    }
}

fn append(out: &Path, line: &Line) -> Result<(), String> {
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

/// A closed error for `stage`: the probe's errors carry no path or text.
fn failed<E>(stage: &'static str) -> impl FnOnce(E) -> String {
    move |_| format!("stop-probe: {stage} failed")
}

/// The take's audio files, removed when the take ends however it ends.
struct TakeFiles(Vec<PathBuf>);

impl Drop for TakeFiles {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// A fresh path for one of the probe's own audio files.
fn probe_file(app: &AppHandle) -> Result<PathBuf, String> {
    let data = app.path().app_data_dir().map_err(failed("app data"))?;
    let dir = crate::recording::file_jobs::cli_directory(&data).map_err(failed("audio folder"))?;
    let path = dir.join(format!("stop-probe-{}.wav", uuid::Uuid::new_v4().simple()));
    Ok(path)
}

async fn download(app: &AppHandle, engine: &str) -> Result<(), String> {
    let model = model_for(engine);
    if engine == "parakeet" {
        let manager = app.state::<crate::parakeet::ParakeetManager>();
        return manager
            .download_model(app, model, None, |_, _, _| {})
            .await
            .map_err(failed("Parakeet download"));
    }
    let whisper =
        app.state::<tauri::async_runtime::RwLock<crate::whisper::manager::WhisperManager>>();
    if whisper.read().await.get_model_path(model).is_some() {
        return Ok(());
    }
    let (info, path, dir) = {
        let manager = whisper.read().await;
        let (info, path) = manager
            .get_model_info(model)
            .map_err(failed("Whisper catalog"))?;
        (info, path, manager.models_dir())
    };
    crate::whisper::manager::WhisperManager::download_model_file(
        &info,
        &path,
        &dir,
        None,
        |_, _| {},
    )
    .await
    .map_err(failed("Whisper download"))?;
    whisper.write().await.refresh_downloaded_status();
    Ok(())
}

pub(crate) async fn run(
    app: &AppHandle,
    args: StopProbeArgs,
) -> Result<(), Box<dyn std::error::Error>> {
    let engines = args
        .engines
        .iter()
        .map(|engine| engine_code(engine))
        .collect::<Result<Vec<_>, _>>()?;
    let mut distinct = engines.clone();
    distinct.sort_unstable();
    distinct.dedup();
    if crate::writing::polish_enabled(app).map_err(failed("settings"))? {
        return Err(
            "turn Polish off first: stop-probe must not send text to an AI provider".into(),
        );
    }
    let clip = read_clip(&args.wav)?;
    if let Some(threads) = args.onnx_threads {
        crate::parakeet::onnx::threads::set_cli_override(threads.into());
    }
    if args.download {
        for engine in &distinct {
            download(app, engine).await?;
        }
    }
    let device_samples = to_device_rate(&clip.samples);
    let hold = hold::HoldKey::start()?;
    let gap = Duration::from_millis(args.gap_ms);
    for round in 0..args.takes {
        for (index, engine) in engines.iter().enumerate() {
            let mut line = take(app, &clip, &device_samples, engine, gap, &hold).await?;
            line.engine = engine;
            line.clip = clip.code;
            line.take = round * engines.len() as u32 + index as u32 + 1;
            line.audio_ms = Some(duration_ms(clip.duration()));
            line.speech_end_ms = Some(duration_ms(clip.speech_end));
            line.gap_ms = Some(duration_ms(gap));
            line.onnx_threads = (*engine == "parakeet")
                .then(crate::parakeet::onnx::threads::used)
                .flatten()
                .map(|threads| threads as u64);
            append(&args.out, &line)?;
            tokio::time::sleep(BETWEEN_TAKES).await;
        }
    }
    if args.cli_decode {
        for engine in &distinct {
            append(&args.out, &cli_decode(app, &clip, engine).await?)?;
        }
    }
    Ok(())
}

/// The clip's decode through the CLI's file path, for the takes' ratio. It
/// decodes a private copy of the bytes that were checked against [`CLIPS`],
/// never the path again.
async fn cli_decode(app: &AppHandle, clip: &Clip, engine: &'static str) -> Result<Line, String> {
    let path = probe_file(app)?;
    let _files = TakeFiles(vec![path.clone()]);
    std::fs::write(&path, &clip.bytes).map_err(failed("clip copy"))?;
    let marks = stop_stages::Armed::new();
    crate::commands::audio::transcribe_audio_file_for_cli(
        app.clone(),
        path.to_string_lossy().into_owned(),
        model_for(engine).to_string(),
        Some(engine.to_string()),
        Some("en".to_string()),
        None,
        None,
        Default::default(),
    )
    .await
    .map_err(failed("CLI decode"))?;
    let mut line = cli_line(&marks.finish());
    line.engine = engine;
    line.clip = clip.code;
    line.audio_ms = Some(duration_ms(clip.duration()));
    Ok(line)
}

/// One take: hold the key, feed the clip, release at speech end plus the gap,
/// then the desktop stop's pieces in order.
async fn take(
    app: &AppHandle,
    clip: &Clip,
    device_samples: &[f32],
    engine: &'static str,
    gap: Duration,
    hold: &hold::HoldKey,
) -> Result<Line, String> {
    use crate::recording::queue;
    use crate::transcription::TranscriptionSource;

    let active = crate::transcription::engines::resolve_engine_for_model(
        app,
        model_for(engine),
        Some(engine),
    )
    .await
    .map_err(failed("engine selection"))?;
    let job = crate::commands::audio::build_transcription_job(
        TranscriptionSource::DesktopRecording,
        active.engine_name(),
        active.model_name(),
        Some("en".to_string()),
        false,
    );
    let state = app.state::<crate::AppState>();
    let generation = crate::commands::audio::begin_recording_generation();
    queue::claim(
        &state,
        generation,
        crate::transcription::request::CancellationToken::new(),
        crate::recording::start_source::StartSource::HoldHotkey,
    );
    let path = probe_file(app)?;
    let mut files = TakeFiles(vec![path.clone()]);

    let (input, started) = FileFeed::probe(device_samples.to_vec());
    let mut recorder = AudioRecorder::new();
    recorder.set_file_feed(input);
    let interrupt = CaptureInterrupt::default();
    let held = hold.press()?;
    let readiness = recorder
        .start_recording(
            path.to_str().ok_or("stop-probe: audio path failed")?,
            None,
            true,
            generation,
            interrupt.clone(),
            Arc::new(|| false),
            None,
            Instant::now(),
        )
        .map_err(failed("recorder start"))?;
    // A readiness timeout (None) fails the take as a failed start does.
    if !matches!(
        wait_for_readiness(readiness, &interrupt).await,
        Some(RecordingReadiness::Ready { .. })
    ) {
        let _ = recorder.stop_recording();
        return Err("stop-probe: recorder readiness failed".into());
    }
    let started = *started.get().ok_or("stop-probe: probe feed failed")?;
    tokio::time::sleep_until((started + clip.speech_end + gap).into()).await;

    let marks = stop_stages::Armed::new();
    let released = held.release();
    let stop_start = Instant::now();
    let (released, handler) = match released {
        Ok(times) => times,
        Err(error) => {
            let _ = recorder.stop_recording();
            return Err(error);
        }
    };
    let ticket = queue::stopped(app, generation);
    let stopped = recorder.stop_recording_with_post_roll(STOP_POST_ROLL);
    let recorder_stopped = Instant::now();
    stopped.map_err(failed("recorder stop"))?;

    let normalized = crate::commands::audio::prepare_local_audio(&path, engine == "whisper")
        .await
        .map_err(|partial| {
            files.0.push(partial);
            "stop-probe: normalize failed"
        })?;
    files.0.push(normalized.path.clone());
    let normalized_at = Instant::now();

    if !queue::wait_to_transcribe(app, generation).await {
        return Err("stop-probe: queue failed".into());
    }
    let queued = Instant::now();
    let request = crate::commands::audio::build_desktop_transcription_request(
        app,
        &active,
        &job,
        crate::transcription::request::TranscriptionAudio::desktop(normalized.path, normalized.pcm),
        generation,
    )
    .map_err(failed("transcription request"))?;
    let result = crate::transcription::executor::transcribe_with_app(app, request)
        .await
        .map_err(failed("engine"))?;
    let engine_done = Instant::now();
    let writing = crate::writing::process_transcription_at(
        app.clone(),
        result,
        generation,
        queue::desktop_dictation(generation),
    )
    .await
    .map_err(failed("writing"))?;
    let written = Instant::now();
    if !queue::wait_to_land(app, generation, queue::Landing::Text).await {
        return Err("stop-probe: landing failed".into());
    }
    let landed = Instant::now();
    if let Some(settle) = crate::commands::audio::focus_settle_after_hide(true) {
        tokio::time::sleep(settle).await;
    }
    let settled = Instant::now();
    let delivered = deliver(writing.final_text).await?;
    drop(ticket);
    Ok(take_line(
        &Timeline {
            released,
            handler,
            stop_start,
            recorder_stopped,
            normalized: normalized_at,
            queued,
            engine_done,
            written,
            landed,
            settled,
            pasted: delivered,
        },
        &marks.finish(),
    ))
}

/// Only a posted paste counts: a paste left on the clipboard, refused or held
/// at the key landed nothing.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn pasted(
    outcome: &Result<crate::commands::text::PasteOutcome, crate::recording::queue::HeldReason>,
) -> bool {
    matches!(outcome, Ok(crate::commands::text::PasteOutcome::Pasted))
}

/// The product's clipboard paste into the focused field, then its clipboard
/// restore, which a process about to exit must wait for. Returns whether the
/// paste posted.
#[cfg(target_os = "windows")]
async fn deliver(text: String) -> Result<Option<bool>, String> {
    use crate::recording::queue::Commit;
    let outcome = tokio::task::spawn_blocking(move || {
        let outcome = crate::commands::text::paste_without_app(text, &|| Commit::Paste);
        crate::commands::text::wait_for_clipboard_restore();
        outcome
    })
    .await
    .map_err(failed("paste"))?
    .map_err(failed("paste"))?;
    Ok(Some(pasted(&outcome)))
}

/// Only Windows pastes: macOS leaves a paste with no app on the clipboard.
#[cfg(not(target_os = "windows"))]
async fn deliver(_: String) -> Result<Option<bool>, String> {
    Ok(None)
}

/// The hold key: F24 under a real keyboard hook, pressed and released by
/// injected input as a person's hold-to-talk key would be.
#[cfg(target_os = "windows")]
mod hold {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use keytrigger::{KeyPhase, KeySpec, NamedKey, Trigger, TriggerEngine};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VK_F24,
    };

    /// How long the hook may take to report the release before the take fails.
    const HEARD_WITHIN: Duration = Duration::from_secs(2);

    pub(super) struct HoldKey {
        engine: TriggerEngine,
        released: mpsc::Receiver<Instant>,
    }

    impl HoldKey {
        pub(super) fn start() -> Result<Self, String> {
            let engine = TriggerEngine::new();
            engine.set_bindings(vec![(
                "stop-probe".into(),
                Trigger::SingleKey {
                    key: KeySpec::Named(NamedKey::F24),
                },
            )]);
            let (sender, released) = mpsc::channel();
            engine
                .start(move |event| {
                    if event.phase == KeyPhase::Released {
                        let _ = sender.send(Instant::now());
                    }
                })
                .map_err(|_| "stop-probe: keyboard hook start failed".to_string())?;
            // The hook thread installs its hook after start returns.
            std::thread::sleep(Duration::from_millis(300));
            Ok(Self { engine, released })
        }

        /// Press the key. It goes up again when the returned hold drops.
        pub(super) fn press(&self) -> Result<Held<'_>, String> {
            inject(false)?;
            Ok(Held {
                key: self,
                down: true,
            })
        }
    }

    impl Drop for HoldKey {
        fn drop(&mut self) {
            self.engine.stop();
        }
    }

    pub(super) struct Held<'a> {
        key: &'a HoldKey,
        down: bool,
    }

    impl Held<'_> {
        /// Release the key: when it was injected and when the hook reported
        /// it. A release the hook did not hear fails the take.
        pub(super) fn release(mut self) -> Result<(Instant, Option<Instant>), String> {
            while self.key.released.try_recv().is_ok() {}
            let released = Instant::now();
            inject(true)?;
            self.down = false;
            let heard =
                self.key.released.recv_timeout(HEARD_WITHIN).map_err(|_| {
                    "stop-probe: keyboard hook did not hear the release".to_string()
                })?;
            Ok((released, Some(heard)))
        }
    }

    impl Drop for Held<'_> {
        fn drop(&mut self) {
            if self.down {
                let _ = inject(true);
            }
        }
    }

    fn inject(up: bool) -> Result<(), String> {
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_F24,
                    wScan: 0,
                    dwFlags: if up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        // SAFETY: one valid INPUT with its own size.
        let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        if sent == 1 {
            Ok(())
        } else {
            Err("stop-probe: hold key injection failed".into())
        }
    }
}

/// No hook elsewhere: the release is the scripted instant itself.
#[cfg(not(target_os = "windows"))]
mod hold {
    use std::time::Instant;

    pub(super) struct HoldKey;

    impl HoldKey {
        pub(super) fn start() -> Result<Self, String> {
            Ok(Self)
        }

        pub(super) fn press(&self) -> Result<Held, String> {
            Ok(Held)
        }
    }

    pub(super) struct Held;

    impl Held {
        pub(super) fn release(self) -> Result<(Instant, Option<Instant>), String> {
            Ok((Instant::now(), None))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::text::PasteOutcome;
    use crate::recording::queue::HeldReason;

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    fn timeline(base: Instant) -> Timeline {
        Timeline {
            released: at(base, 0),
            handler: Some(at(base, 2)),
            stop_start: at(base, 2),
            recorder_stopped: at(base, 300),
            normalized: at(base, 340),
            queued: at(base, 341),
            engine_done: at(base, 900),
            written: at(base, 905),
            landed: at(base, 906),
            settled: at(base, 926),
            pasted: Some(pasted(&Ok(PasteOutcome::Pasted))),
        }
    }

    #[test]
    fn a_take_line_times_each_stage_between_its_marks() {
        let base = Instant::now();
        let marks: Vec<(Mark, Instant)> = [
            (Mark::StopReceived, 3),
            (Mark::PostRollDone, 253),
            (Mark::DrainDone, 263),
            (Mark::WriterTapJoined, 290),
            (Mark::NormalizeRead, 320),
            (Mark::NormalizeGain, 325),
            (Mark::NormalizeTrim, 330),
            (Mark::EngineAdmitted, 345),
            (Mark::ModelLoadStart, 350),
            (Mark::ModelLoadEnd, 600),
            (Mark::DecodeStart, 610),
            (Mark::DecodeEnd, 700),
            // A Whisper retry decodes again; both count.
            (Mark::DecodeStart, 750),
            (Mark::DecodeEnd, 850),
            (Mark::LeadingSpaceStart, 930),
            (Mark::LeadingSpaceDone, 940),
            (Mark::ClipboardSettleStart, 941),
            (Mark::ClipboardSettleDone, 967),
            (Mark::SendInputSettleStart, 950 + 20),
            (Mark::SendInput, 1_020),
        ]
        .into_iter()
        .map(|(mark, ms)| (mark, at(base, ms)))
        .collect();
        let line = take_line(&timeline(base), &marks);
        assert_eq!(line.hotkey_to_handler_ms, Some(2.0));
        assert_eq!(line.post_roll_ms, Some(250.0));
        assert_eq!(line.drain_ms, Some(10.0));
        assert_eq!(line.writer_tap_join_ms, Some(27.0));
        assert_eq!(line.recorder_stop_ms, Some(298.0));
        assert_eq!(
            (
                line.normalize_read_ms,
                line.normalize_gain_ms,
                line.normalize_trim_ms,
                line.normalize_write_ms,
                line.normalize_ms
            ),
            (Some(20.0), Some(5.0), Some(5.0), Some(10.0), Some(40.0))
        );
        assert_eq!(line.queue_ms, Some(1.0));
        assert_eq!(line.engine_admission_ms, Some(4.0));
        assert_eq!(
            (line.model_load_ms, line.model_cold),
            (Some(250.0), Some(1))
        );
        assert_eq!(line.decode_ms, Some(190.0));
        assert_eq!(line.engine_ms, Some(559.0));
        assert_eq!(line.writing_ms, Some(5.0));
        assert_eq!(line.land_ms, Some(1.0));
        assert_eq!(line.pill_settle_ms, Some(20.0));
        assert_eq!(line.leading_space_ms, Some(10.0));
        assert_eq!(line.clipboard_settle_ms, Some(26.0));
        assert_eq!(line.pre_paste_ms, Some(3.0));
        assert_eq!(line.sendinput_settle_ms, Some(50.0));
        assert_eq!(line.release_to_text_ms, Some(905.0));
        assert_eq!(line.release_to_sendinput_ms, Some(1_020.0));
        assert_eq!(line.pasted, Some(1));
    }

    #[test]
    fn a_warm_take_loads_nothing_and_stages_that_did_not_run_stay_empty() {
        let base = Instant::now();
        let mut times = timeline(base);
        times.handler = None;
        times.pasted = None;
        let marks = [
            (Mark::DecodeStart, at(base, 400)),
            (Mark::DecodeEnd, at(base, 480)),
        ];
        let line = take_line(&times, &marks);
        assert_eq!((line.model_load_ms, line.model_cold), (Some(0.0), Some(0)));
        assert_eq!(line.decode_ms, Some(80.0));
        assert_eq!(line.hotkey_to_handler_ms, None);
        assert_eq!(line.post_roll_ms, None);
        assert_eq!(line.release_to_sendinput_ms, None);
        assert_eq!(line.pasted, None);
    }

    #[test]
    fn a_paste_left_on_the_clipboard_or_held_is_not_pasted() {
        let base = Instant::now();
        for outcome in [
            Ok(PasteOutcome::LeftInClipboard),
            Ok(PasteOutcome::NoPermission),
            Err(HeldReason::NotInFront),
        ] {
            let mut times = timeline(base);
            times.pasted = Some(pasted(&outcome));
            // Keys sent do not make a paste that did not post count.
            let marks = [
                (Mark::SendInputSettleStart, at(base, 960)),
                (Mark::SendInput, at(base, 1_010)),
            ];
            assert_eq!(take_line(&times, &marks).pasted, Some(0));
        }
        assert_eq!(take_line(&timeline(base), &[]).pasted, Some(1));
    }

    #[test]
    fn a_failed_load_and_the_load_that_replaced_it_both_count() {
        let base = Instant::now();
        let marks = [
            (Mark::ModelLoadStart, at(base, 350)),
            (Mark::ModelLoadStart, at(base, 400)),
            (Mark::ModelLoadEnd, at(base, 650)),
        ];
        let line = take_line(&timeline(base), &marks);
        assert_eq!(
            (line.model_load_ms, line.model_cold),
            (Some(300.0), Some(1))
        );
    }

    #[test]
    fn the_line_holds_numbers_and_closed_codes_only() {
        let base = Instant::now();
        let mut line = take_line(&timeline(base), &[]);
        line.engine = "parakeet";
        line.clip = "fleurs-en-5s";
        line.take = 3;
        let value = serde_json::to_value(&line).unwrap();
        for (key, field) in value.as_object().unwrap() {
            match key.as_str() {
                "kind" => assert!(["take", "cli"].contains(&field.as_str().unwrap())),
                "engine" => assert!(["whisper", "parakeet"].contains(&field.as_str().unwrap())),
                "clip" => assert!(CLIPS.iter().any(|(_, code)| Some(*code) == field.as_str())),
                _ => assert!(
                    field.is_number() || field.is_null(),
                    "{key} is not a number"
                ),
            }
        }
    }

    #[test]
    fn a_clip_that_is_not_pinned_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: CLIP_RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for i in 0..CLIP_RATE {
            writer.write_sample(((i % 64) as i16 - 32) * 400).unwrap();
        }
        writer.finalize().unwrap();
        let refused = read_clip(&path).err().unwrap();
        assert_eq!(refused, "stop-probe only takes the pinned CI clips");
    }

    #[test]
    fn speech_ends_with_the_last_window_at_the_voice_level() {
        let mut samples = vec![0.0f32; 16_000];
        for sample in &mut samples[3_200..8_000] {
            *sample = 0.1;
        }
        samples[12_000] = 0.0001;
        assert_eq!(speech_end(&samples), Some(Duration::from_millis(500)));
        assert_eq!(speech_end(&vec![0.0f32; 16_000]), None);
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;
    /// The probe runs the recorder's real worker with no device: the WAV it
    /// writes holds the clip, in order, then the silence after it, post-roll
    /// included.
    #[test]
    fn a_probe_take_writes_the_clip_through_the_recorder() {
        let clip: Vec<f32> = (0..PROBE_RATE as usize / 5)
            .map(|i| ((i % 400) as f32 - 200.0) / 400.0)
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.wav");
        let (input, started) = FileFeed::probe(clip.clone());
        let mut recorder = AudioRecorder::new();
        recorder.set_file_feed(input);
        let ready = recorder
            .start_recording(
                path.to_str().unwrap(),
                None,
                true,
                1,
                CaptureInterrupt::default(),
                Arc::new(|| false),
                None,
                Instant::now(),
            )
            .unwrap();
        assert!(matches!(
            ready.blocking_recv(),
            Ok(RecordingReadiness::Ready { .. })
        ));
        let clip_end = *started.get().unwrap() + Duration::from_millis(300);
        std::thread::sleep(clip_end.saturating_duration_since(Instant::now()));
        recorder
            .stop_recording_with_post_roll(STOP_POST_ROLL)
            .unwrap();

        let mut reader = hound::WavReader::open(&path).unwrap();
        let spec = reader.spec();
        assert_eq!((spec.sample_rate, spec.channels), (PROBE_RATE, 1));
        let written: Vec<i16> = reader.samples::<i16>().map(Result::unwrap).collect();
        let post_roll = (PROBE_RATE as f64 * STOP_POST_ROLL.as_secs_f64()) as usize;
        assert!(written.len() >= clip.len() + post_roll);
        for (sample, expected) in written.iter().zip(&clip) {
            assert!((i32::from(*sample) - (expected * 32767.0) as i32).abs() <= 1);
        }
        assert!(written[clip.len()..].iter().all(|&sample| sample == 0));
    }
}
