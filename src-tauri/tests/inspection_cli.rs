use std::process::Command;

#[test]
fn usage_errors_never_echo_invalid_arguments() {
    #[cfg(unix)]
    let invalid = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(b"CANARY-\xff".to_vec())
    };
    #[cfg(not(unix))]
    let invalid = std::ffi::OsString::from("CANARY-invalid");
    for name in ["settings", "providers"] {
        let out = Command::new(env!("CARGO_BIN_EXE_voicetypr"))
            .arg(name)
            .arg(&invalid)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("CANARY"));
        assert!(
            serde_json::from_slice::<serde_json::Value>(&out.stderr).unwrap()["error"].is_string()
        );
    }
}

// macOS resolves AppData under HOME. Windows uses system known folders,
// so it exercises isolated state through the mock runtime instead.
#[cfg(target_os = "macos")]
#[test]
fn inspection_process_is_read_only_and_redacts_stdout_and_stderr() {
    use std::fs;
    let home = tempfile::tempdir().unwrap();
    let data = home
        .path()
        .join("Library/Application Support/com.ideaplexa.voicetypr");
    let path = data.join("settings");
    for (contents, valid) in [
        (None, true),
        (
            Some(
                r#"{"ai_provider":"custom","ai_model":"/CANARY-path","ai_custom_base_url":"https://CANARY.invalid","ai_api_key_custom":"CANARY-key","sharing_password":"CANARY-password","enhancement_options":{"prompt":"CANARY-prompt"}}"#,
            ),
            true,
        ),
        (Some("{CANARY-corrupt"), false),
    ] {
        if let Some(bytes) = contents {
            fs::create_dir_all(&data).unwrap();
            fs::write(&path, bytes).unwrap();
        }
        let modified = fs::metadata(&path).ok().map(|m| m.modified().unwrap());
        for name in ["settings", "providers"] {
            for json in [true, false] {
                let mut cmd = Command::new(env!("CARGO_BIN_EXE_voicetypr"));
                cmd.env("HOME", home.path()).arg(name);
                if json {
                    cmd.arg("--json");
                }
                let out = cmd.output().unwrap();
                assert_eq!(out.status.code(), Some(if valid { 0 } else { 1 }));
                for stream in [&out.stdout, &out.stderr] {
                    assert!(!String::from_utf8_lossy(stream).contains("CANARY"));
                }
                assert_eq!(out.stderr.is_empty(), valid);
                assert_eq!(out.stdout.is_empty(), !valid);
                if json {
                    let parsed: serde_json::Value =
                        serde_json::from_slice(if valid { &out.stdout } else { &out.stderr })
                            .unwrap();
                    if valid {
                        assert_eq!(parsed["schema_version"], 1);
                    } else {
                        assert!(parsed["error"].is_string());
                    }
                }
                if let Some(bytes) = contents {
                    assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
                    assert_eq!(
                        Some(fs::metadata(&path).unwrap().modified().unwrap()),
                        modified
                    );
                    assert_eq!(fs::read_dir(&data).unwrap().count(), 1);
                } else {
                    assert!(!data.exists());
                }
            }
        }
    }
}
