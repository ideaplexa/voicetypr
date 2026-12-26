use std::time::Duration;

#[cfg(any(target_os = "macos", windows, all(test, unix)))]
use {
    std::process::Stdio,
    tokio::{io::AsyncWriteExt, process::Command},
};

use tokio_util::sync::CancellationToken;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(super) enum SpeechError {
    #[error("Voice must contain 1 to 80 ASCII letters, digits, spaces, hyphens, underscores or parentheses and start with a letter or digit")]
    InvalidVoice,
    #[error("Speech rate must be between 90 and 400 words per minute")]
    InvalidRate,
    #[cfg(not(any(target_os = "macos", windows)))]
    #[error("System speech is unavailable on this operating system")]
    Unsupported,
    #[cfg(any(target_os = "macos", windows, all(test, unix)))]
    #[error("Could not start system speech")]
    Start,
    #[cfg(any(target_os = "macos", windows, all(test, unix)))]
    #[error("System speech failed")]
    Playback,
    #[cfg(any(target_os = "macos", windows, all(test, unix)))]
    #[error("System speech timed out")]
    Timeout,
    #[error("System speech was interrupted")]
    Cancelled,
}

pub(super) struct VoiceOptions {
    voice: Option<String>,
    rate: Option<u16>,
}

impl VoiceOptions {
    pub(super) fn new(voice: Option<String>, rate: Option<u16>) -> Result<Self, SpeechError> {
        if let Some(name) = &voice {
            if name.len() > 80
                || !name
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                || !name.bytes().all(|ch| {
                    ch.is_ascii_alphanumeric() || matches!(ch, b' ' | b'-' | b'_' | b'(' | b')')
                })
            {
                return Err(SpeechError::InvalidVoice);
            }
        }
        if rate.is_some_and(|rate| !(90..=400).contains(&rate)) {
            return Err(SpeechError::InvalidRate);
        }
        Ok(Self { voice, rate })
    }
}

#[derive(Clone, Default)]
pub(crate) struct SpeechHandle(CancellationToken);

impl SpeechHandle {
    #[cfg(test)]
    pub(crate) async fn cancelled(&self) {
        self.0.cancelled().await;
    }

    pub(crate) fn stop_speaking(&self) {
        self.0.cancel();
    }
}

pub(super) trait SpeechRunner {
    async fn speak(
        &self,
        text: &str,
        options: &VoiceOptions,
        timeout: Duration,
        handle: &SpeechHandle,
    ) -> Result<(), SpeechError>;
}

pub(super) struct SystemSpeech;

impl SpeechRunner for SystemSpeech {
    async fn speak(
        &self,
        text: &str,
        options: &VoiceOptions,
        timeout: Duration,
        handle: &SpeechHandle,
    ) -> Result<(), SpeechError> {
        #[cfg(any(target_os = "macos", windows))]
        {
            run_child(system_command(options)?, text, timeout, handle).await
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = (text, &options.voice, options.rate, timeout, handle);
            Err(SpeechError::Unsupported)
        }
    }
}

#[cfg(target_os = "macos")]
fn system_command(options: &VoiceOptions) -> Result<Command, SpeechError> {
    let mut command = Command::new("/usr/bin/say");
    command.args(["-f", "-"]);
    if let Some(voice) = &options.voice {
        command.arg("-v").arg(voice);
    }
    if let Some(rate) = options.rate {
        command.arg("-r").arg(rate.to_string());
    }
    Ok(command)
}

#[cfg(windows)]
fn system_command(options: &VoiceOptions) -> Result<Command, SpeechError> {
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Speech
$synth = [System.Speech.Synthesis.SpeechSynthesizer]::new()
try {
    if ($env:VOICETYPR_TTS_VOICE) { $synth.SelectVoice($env:VOICETYPR_TTS_VOICE) }
    if ($env:VOICETYPR_TTS_RATE) { $synth.Rate = [int]$env:VOICETYPR_TTS_RATE }
    $synth.SetOutputToDefaultAudioDevice()
    $synth.Speak([Console]::In.ReadToEnd())
} finally {
    $synth.Dispose()
}
"#;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let root = std::env::var_os("SystemRoot").ok_or(SpeechError::Start)?;
    let executable =
        std::path::PathBuf::from(root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    if !executable.is_absolute() {
        return Err(SpeechError::Start);
    }
    let mut command = Command::new(executable);
    command.creation_flags(CREATE_NO_WINDOW);
    command.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        SCRIPT,
    ]);
    command
        .env_remove("VOICETYPR_TTS_VOICE")
        .env_remove("VOICETYPR_TTS_RATE");
    if let Some(voice) = &options.voice {
        command.env("VOICETYPR_TTS_VOICE", voice);
    }
    if let Some(rate) = options.rate {
        // SAPI exposes a relative speed (-10..=10) rather than absolute WPM.
        let relative =
            ((i32::from(rate) - 180) * 10 / if rate < 180 { 90 } else { 220 }).clamp(-10, 10);
        command.env("VOICETYPR_TTS_RATE", relative.to_string());
    }
    Ok(command)
}

#[cfg(any(target_os = "macos", windows, all(test, unix)))]
async fn run_child(
    mut command: Command,
    text: &str,
    timeout: Duration,
    handle: &SpeechHandle,
) -> Result<(), SpeechError> {
    if handle.0.is_cancelled() {
        return Err(SpeechError::Cancelled);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| SpeechError::Start)?;

    let result = tokio::select! {
        biased;
        () = handle.0.cancelled() => Err(SpeechError::Cancelled),
        result = tokio::time::timeout(timeout, async {
            let mut input = child.stdin.take().ok_or(SpeechError::Playback)?;
            input.write_all(text.as_bytes()).await.map_err(|_| SpeechError::Playback)?;
            drop(input);
            match child.wait().await {
                Ok(status) if status.success() => Ok(()),
                _ => Err(SpeechError::Playback),
            }
        }) => result.unwrap_or(Err(SpeechError::Timeout)),
    };
    if result.is_err() {
        // Kill and reap before the CLI exits. kill_on_drop also covers a dropped future.
        let _ = child.kill().await;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_voice_and_rate() {
        for name in ["", "-v", "?", "Voice\nName", "Voice;Name", "Voice/Name"] {
            assert_eq!(
                VoiceOptions::new(Some(name.into()), None).err(),
                Some(SpeechError::InvalidVoice)
            );
        }
        assert!(VoiceOptions::new(Some("Samantha (Enhanced)".into()), Some(90)).is_ok());
        assert!(VoiceOptions::new(None, Some(400)).is_ok());
        for rate in [89, 401] {
            assert_eq!(
                VoiceOptions::new(None, Some(rate)).err(),
                Some(SpeechError::InvalidRate)
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_command_uses_stdin_with_voice_and_rate() {
        let options = VoiceOptions::new(Some("Samantha".into()), Some(195)).unwrap();
        let command = system_command(&options).unwrap();
        assert_eq!(command.as_std().get_program(), "/usr/bin/say");
        assert_eq!(
            command.as_std().get_args().collect::<Vec<_>>(),
            ["-f", "-", "-v", "Samantha", "-r", "195"]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn delivers_exact_bytes_on_stdin_and_maps_process_errors() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", r#"[ "$#" -eq 0 ] && [ "$(cat)" = 'café $HOME' ]"#]);
        let handle = SpeechHandle::default();
        let timeout = Duration::from_secs(2);
        assert_eq!(
            run_child(command, "café $HOME", timeout, &handle).await,
            Ok(())
        );
        assert_eq!(
            run_child(Command::new("/usr/bin/false"), "reply", timeout, &handle).await,
            Err(SpeechError::Playback)
        );
        assert_eq!(
            run_child(
                Command::new("/no-such-speech-command"),
                "reply",
                timeout,
                &handle
            )
            .await,
            Err(SpeechError::Start)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn times_out_and_cancels_even_if_the_child_does_not_read_stdin() {
        let blocked_text = "x".repeat(1024 * 1024);
        let sleeper = || {
            let mut command = Command::new("/bin/sleep");
            command.arg("30");
            command
        };
        let handle = SpeechHandle::default();
        assert_eq!(
            run_child(sleeper(), &blocked_text, Duration::ZERO, &handle).await,
            Err(SpeechError::Timeout)
        );

        let (result, ()) = tokio::join!(
            run_child(sleeper(), &blocked_text, Duration::from_secs(2), &handle),
            async { handle.stop_speaking() },
        );
        assert_eq!(result, Err(SpeechError::Cancelled));
        assert_eq!(
            run_child(sleeper(), "", Duration::ZERO, &handle).await,
            Err(SpeechError::Cancelled)
        );
    }
}
