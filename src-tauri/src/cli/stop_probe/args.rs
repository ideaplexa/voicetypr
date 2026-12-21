use std::path::PathBuf;

use clap::Args;

#[derive(Args, Debug, Clone)]
pub(crate) struct StopProbeArgs {
    /// One of the pinned CI clips (16 kHz mono WAV).
    #[arg(long)]
    pub(super) wav: PathBuf,
    /// whisper or parakeet. Repeat it for a sequence of takes in one process.
    #[arg(long = "engine", required = true)]
    pub(super) engines: Vec<String>,
    /// Runs of the engine sequence.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..=20))]
    pub(super) takes: u32,
    /// Release the hold key this long after the clip's last speech.
    #[arg(long, default_value_t = 300, value_parser = clap::value_parser!(u64).range(0..=5_000))]
    pub(super) gap_ms: u64,
    /// Intra-op threads for the Windows Parakeet ONNX session.
    #[arg(long, value_parser = clap::value_parser!(u16).range(1..=64))]
    pub(super) onnx_threads: Option<u16>,
    /// After the takes, decode the clip once per engine through the CLI's file path.
    #[arg(long)]
    pub(super) cli_decode: bool,
    /// Download a missing model first, through the app's own pinned download.
    #[arg(long)]
    pub(super) download: bool,
    /// File to append the JSON lines to.
    #[arg(long)]
    pub(super) out: PathBuf,
}
