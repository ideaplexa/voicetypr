mod prepare;
mod runner;

use std::error::Error;
use std::io::{self, Read};
use std::time::{Duration, Instant};

use clap::Args;
use serde::Serialize;

use prepare::prepare_agent_reply_for_speech;
pub(crate) use runner::SpeechHandle;
use runner::{SpeechRunner, SystemSpeech, VoiceOptions};

pub(crate) const MAX_INPUT_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_CHARS: u32 = 10_000;
pub(crate) const DEFAULT_CHARS: u32 = 2000;
const PLAYBACK_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Args)]
#[group(skip)]
pub(crate) struct SpeakArgs {
    /// Read a UTF-8 reply from stdin. Prefer this for private text.
    #[arg(long, required_unless_present = "text", conflicts_with = "text")]
    stdin: bool,
    /// Reply text. May be visible in the calling process's arguments or shell history.
    #[arg(long)]
    text: Option<String>,
    /// Name of an installed system voice.
    #[arg(long)]
    voice: Option<String>,
    /// Speech speed in words per minute (90–400). Windows uses a relative approximation.
    #[arg(long)]
    rate: Option<u16>,
    /// Maximum number of characters to speak.
    #[arg(long, default_value_t = DEFAULT_CHARS, value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_CHARS)))]
    max_chars: u32,
    /// Prepare the reply and print metadata without playing audio.
    #[arg(long)]
    dry_run: bool,
    /// Print JSON status without reply text.
    #[arg(long)]
    pub(crate) json: bool,
}

impl std::fmt::Debug for SpeakArgs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("SpeakArgs").finish_non_exhaustive()
    }
}

#[derive(Serialize)]
pub(crate) struct SpeechStatus {
    spoken: bool,
    char_count: usize,
    code_blocks_omitted: usize,
    truncated: bool,
    duration_ms: u128,
}

pub(crate) struct SpeechRequest {
    handle: SpeechHandle,
    text: String,
    options: VoiceOptions,
    max_chars: u32,
    dry_run: bool,
}

impl SpeechRequest {
    pub(crate) fn new(
        text: String,
        voice: Option<String>,
        rate: Option<u16>,
        max_chars: u32,
        dry_run: bool,
    ) -> Result<Self, String> {
        if text.len() > MAX_INPUT_BYTES {
            return Err("Speech input exceeds 1 MiB".into());
        }
        if !(1..=MAX_CHARS).contains(&max_chars) {
            return Err(format!("max_chars must be between 1 and {MAX_CHARS}"));
        }
        let options = VoiceOptions::new(voice, rate).map_err(|error| error.to_string())?;
        Ok(Self {
            handle: SpeechHandle::default(),
            text,
            options,
            max_chars,
            dry_run,
        })
    }

    pub(crate) fn playback_handle(&self) -> Option<SpeechHandle> {
        (!self.dry_run).then(|| self.handle.clone())
    }

    pub(crate) async fn play(self) -> Result<SpeechStatus, String> {
        speak(
            &self.text,
            self.max_chars,
            self.dry_run,
            &self.options,
            &SystemSpeech,
            &self.handle,
        )
        .await
        .map_err(|error| error.to_string())
    }
}

pub(crate) fn run(args: &SpeakArgs) -> Result<(), Box<dyn Error>> {
    let options = VoiceOptions::new(args.voice.clone(), args.rate)?;
    let stdin_text;
    let input = if args.stdin {
        let mut bytes = Vec::new();
        io::stdin()
            .lock()
            .take((MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| "Could not read speech stdin")?;
        if bytes.len() > MAX_INPUT_BYTES {
            return Err("Speech input exceeds 1 MiB".into());
        }
        stdin_text = String::from_utf8(bytes).map_err(|_| "Speech stdin must be UTF-8")?;
        stdin_text.as_str()
    } else {
        args.text.as_deref().ok_or("Provide --stdin or --text")?
    };

    let handle = SpeechHandle::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Could not initialize system speech")?;
    let status = runtime.block_on(async {
        let mut speech = std::pin::pin!(speak(
            input,
            args.max_chars,
            args.dry_run,
            &options,
            &SystemSpeech,
            &handle
        ));
        tokio::select! {
            biased;
            interrupt = tokio::signal::ctrl_c(), if !args.dry_run => {
                if interrupt.is_err() {
                    return Err(runner::SpeechError::Cancelled);
                }
                handle.stop_speaking();
                speech.await
            }
            result = &mut speech => result,
        }
    })?;
    if args.json {
        println!("{}", serde_json::to_string(&status)?);
    } else {
        println!(
            "{} characters, {} code blocks omitted, truncated: {}, spoken: {}, duration: {} ms",
            status.char_count,
            status.code_blocks_omitted,
            status.truncated,
            status.spoken,
            status.duration_ms
        );
    }
    Ok(())
}

async fn speak(
    input: &str,
    max_chars: u32,
    dry_run: bool,
    options: &VoiceOptions,
    runner: &impl SpeechRunner,
    handle: &SpeechHandle,
) -> Result<SpeechStatus, runner::SpeechError> {
    let prepared = prepare_agent_reply_for_speech(input, max_chars as usize);
    let spoken = !dry_run && !prepared.text.is_empty();
    let started = Instant::now();
    if spoken {
        runner
            .speak(&prepared.text, options, PLAYBACK_TIMEOUT, handle)
            .await?;
    }
    Ok(SpeechStatus {
        spoken,
        char_count: prepared.char_count,
        code_blocks_omitted: prepared.code_blocks_omitted,
        truncated: prepared.truncated,
        duration_ms: started.elapsed().as_millis(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_speak_cli_and_requires_exactly_one_input() {
        let args = crate::cli::parse_speak_for_test(&[
            "voicetypr",
            "speak",
            "--stdin",
            "--voice",
            "Samantha",
            "--rate",
            "195",
            "--max-chars",
            "500",
            "--dry-run",
            "--json",
        ])
        .unwrap();
        assert!(args.stdin && args.dry_run && args.json);
        assert_eq!(args.voice.as_deref(), Some("Samantha"));
        assert_eq!(args.rate, Some(195));
        assert_eq!(args.max_chars, 500);
        for argv in [
            &["voicetypr", "speak"][..],
            &["voicetypr", "speak", "--stdin", "--text", "reply"],
            &["voicetypr", "speak", "--stdin", "--max-chars", "10001"],
        ] {
            assert!(crate::cli::parse_speak_for_test(argv).is_none());
        }
    }

    struct MockRunner(std::cell::Cell<usize>);

    impl SpeechRunner for MockRunner {
        async fn speak(
            &self,
            text: &str,
            _options: &VoiceOptions,
            timeout: Duration,
            _handle: &SpeechHandle,
        ) -> Result<(), runner::SpeechError> {
            assert_eq!(text, "Private reply");
            assert_eq!(timeout, PLAYBACK_TIMEOUT);
            self.0.set(self.0.get() + 1);
            Ok(())
        }
    }

    #[tokio::test]
    async fn speaks_prepared_text_once_and_reports_only_metadata() {
        let runner = MockRunner(0.into());
        let options = VoiceOptions::new(None, None).unwrap();
        let handle = SpeechHandle::default();
        let status = speak(
            "**Private** reply",
            DEFAULT_CHARS,
            false,
            &options,
            &runner,
            &handle,
        )
        .await
        .unwrap();
        assert!(status.spoken);
        let status = serde_json::to_value(status).unwrap();
        assert_eq!(status["char_count"], 13);
        assert_eq!(status.as_object().unwrap().len(), 5);
        assert!(!status.to_string().contains("Private"));

        let empty = speak(" \n\t ", DEFAULT_CHARS, false, &options, &runner, &handle)
            .await
            .unwrap();
        assert!(!empty.spoken);
        assert_eq!(empty.char_count, 0);
        let dry_run = speak(
            "```rs\nsecret\n```",
            DEFAULT_CHARS,
            true,
            &options,
            &runner,
            &handle,
        )
        .await
        .unwrap();
        assert!(!dry_run.spoken);
        assert_eq!(dry_run.code_blocks_omitted, 1);
        assert_eq!(runner.0.get(), 1);
    }
}
