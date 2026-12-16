use super::{ActionError, ShortcutRunner};

pub(super) struct PlatformRunner;

#[cfg(not(target_os = "macos"))]
impl ShortcutRunner for PlatformRunner {
    fn supported(&self) -> bool {
        false
    }

    fn list(&self) -> Result<Vec<String>, ActionError> {
        Err(ActionError::UnsupportedPlatform)
    }

    fn run(&self, _: &str, _: Option<&str>) -> Result<(), ActionError> {
        Err(ActionError::UnsupportedPlatform)
    }
}

#[cfg(target_os = "macos")]
mod native {
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{ActionError, PlatformRunner, ShortcutRunner};

    const SHORTCUTS: &str = "/usr/bin/shortcuts";
    const LIST_TIMEOUT: Duration = Duration::from_secs(5);
    const RUN_TIMEOUT: Duration = Duration::from_secs(30);
    const MAX_OUTPUT: usize = 256 * 1024;

    impl ShortcutRunner for PlatformRunner {
        fn list(&self) -> Result<Vec<String>, ActionError> {
            let output = execute(Command::new(SHORTCUTS).arg("list"), LIST_TIMEOUT)?;
            let text = std::str::from_utf8(&output).map_err(|_| ActionError::InvalidOutput)?;
            Ok(text
                .lines()
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect())
        }

        fn run(&self, name: &str, input: Option<&str>) -> Result<(), ActionError> {
            let input_file = input.map(private_input_file).transpose()?;
            let mut command = run_command(name, input_file.as_ref());
            execute(&mut command, RUN_TIMEOUT)?;
            Ok(())
        }
    }

    fn run_command(name: &str, input_file: Option<&tempfile::NamedTempFile>) -> Command {
        let mut command = Command::new(SHORTCUTS);
        command.args(["run", name]);
        if let Some(file) = input_file {
            command.arg("--input-path").arg(file.path());
        }
        command
    }

    fn private_input_file(input: &str) -> Result<tempfile::NamedTempFile, ActionError> {
        let mut file = tempfile::Builder::new()
            .prefix("voicetypr-action-input-")
            .suffix(".txt")
            .tempfile()
            .map_err(|_| ActionError::InputUnavailable)?;
        file.write_all(input.as_bytes())
            .map_err(|_| ActionError::InputUnavailable)?;
        Ok(file)
    }

    fn execute(command: &mut Command, timeout: Duration) -> Result<Vec<u8>, ActionError> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| ActionError::LaunchFailed)?;
        let result = (|| {
            let mut stdout = child.stdout.take().ok_or(ActionError::InvalidOutput)?;
            // This descriptor belongs to ChildStdout and remains open throughout the loop.
            if unsafe { libc::fcntl(stdout.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
                return Err(ActionError::InvalidOutput);
            }
            let start = Instant::now();
            let mut output = Vec::new();
            let mut buffer = [0; 8192];
            loop {
                if start.elapsed() >= timeout {
                    return Err(ActionError::TimedOut);
                }
                let eof = match stdout.read(&mut buffer) {
                    Ok(0) => true,
                    Ok(count) => {
                        if output.len() + count > MAX_OUTPUT {
                            return Err(ActionError::OutputTooLarge);
                        }
                        output.extend_from_slice(&buffer[..count]);
                        continue;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
                    Err(_) => return Err(ActionError::InvalidOutput),
                };
                if let Some(status) = child.try_wait().map_err(|_| ActionError::LaunchFailed)? {
                    if !status.success() {
                        return Err(ActionError::NonZeroExit);
                    }
                    if eof {
                        return Ok(output);
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        })();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        result
    }

    #[cfg(test)]
    mod tests {
        use std::os::unix::fs::PermissionsExt;

        use super::*;

        #[test]
        fn private_input_is_written_verbatim_and_removed_on_drop() {
            let input = "private text \\ ; $(ignored)\n";
            let file = private_input_file(input).unwrap();
            let path = file.path().to_owned();
            let command = run_command("Shortcut $(literal name)", Some(&file));
            assert_eq!(command.get_program(), SHORTCUTS);
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                [
                    std::ffi::OsStr::new("run"),
                    std::ffi::OsStr::new("Shortcut $(literal name)"),
                    std::ffi::OsStr::new("--input-path"),
                    path.as_os_str(),
                ]
            );
            assert_eq!(
                file.as_file().metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), input);
            drop(file);
            assert!(!path.exists());
        }

        #[test]
        fn process_runner_enforces_deadline_exit_code_and_output_limit() {
            let timeout = Duration::from_secs(2);
            assert_eq!(
                execute(
                    Command::new("/bin/sleep").arg("3"),
                    Duration::from_millis(25)
                ),
                Err(ActionError::TimedOut)
            );
            assert_eq!(
                execute(&mut Command::new("/usr/bin/false"), timeout),
                Err(ActionError::NonZeroExit)
            );
            assert_eq!(
                execute(Command::new("/usr/bin/yes").arg("private"), timeout),
                Err(ActionError::OutputTooLarge)
            );
        }
    }
}
