use chrono::Local;
use tauri_plugin_log::{Builder as LogBuilder, RotationStrategy, Target, TargetKind};

use crate::recording;

/// Shared log filter predicate applied to every tauri_plugin_log target.
/// Drops noisy third-party logs:
/// - Audio crates (always): whisper_rs, cpal, rubato, hound, audio::level_meter
/// - Symphonia crates (always): their probe and demuxers log bytes read from the file
/// - HTTP/transport crates below Warn: h2, hyper, hyper_util, reqwest, tower
fn log_filter_predicate(metadata: &log::Metadata) -> bool {
    let target = metadata.target();
    // Always drop low-level audio processing noise
    if target.contains("whisper_rs")
        || target.contains("audio::level_meter")
        || target.contains("cpal")
        || target.contains("rubato")
        || target.contains("hound")
        || target.starts_with("symphonia")
    {
        return false;
    }
    // Drop HTTP/transport framing noise at Info/Debug/Trace; keep Warn and Error
    let is_http_transport = target == "h2"
        || target.starts_with("h2::")
        || target.starts_with("hyper")
        || target.starts_with("hyper_util")
        || target.starts_with("reqwest")
        || target.starts_with("tower");
    !(is_http_transport && metadata.level() > log::Level::Warn)
}

// Setup logging with daily rotation
pub(crate) fn setup_logging(identifier: &str) -> tauri_plugin_log::Builder {
    let today = Local::now().format("%Y-%m-%d").to_string();
    let file_target = if cfg!(debug_assertions)
        && identifier == recording::headless::RC_PROFILE
        && std::env::var("VOICETYPR_RC_FAIL_LOG").as_deref() == Ok("1")
    {
        TargetKind::Dispatch(recording::headless::full_log())
    } else {
        TargetKind::LogDir {
            file_name: Some(format!("voicetypr-{}", today)),
        }
    };

    // Release builds keep stdout + the FILE sink at Info (no DEBUG firehose
    // on disk) while the global level stays Debug: the in-memory ring target
    // captures DEBUG lines and every bug report attaches a redacted dump
    // (plan 060). Debug builds log Debug everywhere as before.
    let file_sink_max = if cfg!(debug_assertions) {
        log::Level::Trace
    } else {
        log::Level::Info
    };

    LogBuilder::default()
        // Same line shape as the plugin's default format (UTC date and time),
        // with the message scrubbed before any sink sees it.
        .format(|out, message, record| {
            let message = crate::utils::ring_log::scrub_log_message(&message.to_string());
            out.finish(format_args!(
                "{}[{}][{}] {}",
                chrono::Utc::now().format("[%Y-%m-%d][%H:%M:%S]"),
                record.target(),
                record.level(),
                message
            ));
        })
        .targets([
            Target::new(TargetKind::Stdout)
                .filter(log_filter_predicate)
                .filter(move |m| m.level() <= file_sink_max),
            Target::new(file_target)
                .filter(log_filter_predicate)
                .filter(move |m| m.level() <= file_sink_max),
            Target::new(TargetKind::Dispatch(crate::utils::ring_log::ring_dispatch()))
                .filter(log_filter_predicate),
        ])
        .rotation_strategy(RotationStrategy::KeepAll)
        .max_file_size(10_000_000) // 10MB per file
        .level(log::LevelFilter::Debug)
}
