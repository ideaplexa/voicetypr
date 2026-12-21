#[cfg(target_os = "macos")]
use std::{
    io::Write,
    process::{Command as ProcessCommand, Stdio},
    time::Duration,
};

#[cfg(target_os = "macos")]
const NOW_PLAYING_JXA_SCRIPT: &str = r#"
function run() {
  const MediaRemote = $.NSBundle.bundleWithPath(
    "/System/Library/PrivateFrameworks/MediaRemote.framework/",
  );
  MediaRemote.load;

  const MRNowPlayingRequest = $.NSClassFromString("MRNowPlayingRequest");
  const client = MRNowPlayingRequest.localNowPlayingPlayerPath.client;
  const clientConverted = {
    bundleIdentifier: client.bundleIdentifier.js,
    parentApplicationBundleIdentifier:
      client.parentApplicationBundleIdentifier.js,
  };

  const infoDict = MRNowPlayingRequest.localNowPlayingItem.nowPlayingInfo;
  const infoConverted = {};
  for (const key in infoDict.js) {
    const value = infoDict.valueForKey(key).js;
    if (typeof value !== "object") {
      infoConverted[key] = value;
    } else if (value && typeof value.getTime === "function") {
      try {
        infoConverted[key] = value.getTime();
      } catch (e) {
        infoConverted[key] = value.toString();
      }
    } else {
      infoConverted[key] = value.toString();
    }
  }

  return JSON.stringify({
    isPlaying: MRNowPlayingRequest.localIsPlaying,
    client: clientConverted,
    info: infoConverted,
  });
}
"#;

#[cfg(target_os = "macos")]
#[derive(Debug, Clone)]
pub(super) struct NowPlayingSnapshot {
    pub(super) is_playing: Option<bool>,
}

#[cfg(target_os = "macos")]
pub(super) fn now_playing_snapshot_via_osascript() -> Option<NowPlayingSnapshot> {
    let mut child = ProcessCommand::new("/usr/bin/osascript")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .arg("-l")
        .arg("JavaScript")
        .spawn()
        .ok()?;

    {
        let stdin = child.stdin.as_mut()?;
        stdin.write_all(NOW_PLAYING_JXA_SCRIPT.as_bytes()).ok()?;
    }
    // osascript reads the program until EOF; if the write end stays open in
    // the Child, it never executes and every bounded wait times out.
    drop(child.stdin.take());

    let output = wait_for_output_bounded(child, Duration::from_millis(750)).ok()?;
    if !output.status.success() {
        if log::log_enabled!(log::Level::Debug) {
            let stderr = String::from_utf8_lossy(&output.stderr);
            // Never log process output verbatim: MediaRemote output can
            // carry the user's now-playing title/artist/album (plan 044
            // review). Lengths + exit status are enough to diagnose.
            log::debug!(
                "osascript now playing query failed | status={:?} stdout_len={} stderr_len={}",
                output.status,
                output.stdout.len(),
                stderr.len()
            );
        }
        return None;
    }

    let raw: serde_json::Value = match serde_json::from_slice(&output.stdout) {
        Ok(value) => value,
        Err(err) => {
            if log::log_enabled!(log::Level::Debug) {
                let stderr = String::from_utf8_lossy(&output.stderr);
                // Same privacy rule: lengths only, never raw JSON payloads.
                log::debug!(
                    "osascript now playing JSON parse failed | error={:?} stdout_len={} stderr_len={}",
                    err,
                    output.stdout.len(),
                    stderr.len()
                );
            }

            return None;
        }
    };
    let is_playing = raw.get("isPlaying").and_then(|v| v.as_bool());

    Some(NowPlayingSnapshot { is_playing })
}

/// Wait for a child process with a hard deadline, killing it on timeout.
/// The layered pause joins synchronously on the stop path; an unbounded
/// `wait_with_output` on a stuck `osascript` would hang recording stop and
/// every command queued behind the recorder mutex.
#[cfg(target_os = "macos")]
fn wait_for_output_bounded(
    mut child: std::process::Child,
    timeout: Duration,
) -> std::io::Result<std::process::Output> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait()? {
            Some(_) => return child.wait_with_output(),
            None if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "osascript now-playing query timed out",
                ));
            }
            None => std::thread::sleep(Duration::from_millis(25)),
        }
    }
}
