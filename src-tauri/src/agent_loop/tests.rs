use std::{ffi::OsStr, fs};
use tauri_plugin_store::StoreExt;

use super::{
    diagnose::{count_errors, Bundle},
    install::{install, Outcome, Target, SKILL},
    last_take::{
        consent_allowed, open_latest, open_recording, require_consent, snapshot, MAX_AUDIO_BYTES,
    },
};

const SAVED: &str = "2026-12-16_11-23-44_deadbeef.wav";

#[test]
fn all_targets_preview_install_and_reinstall_the_bundled_skill() {
    for target in [
        Target::Claude,
        Target::Codex,
        Target::Cursor,
        Target::Opencode,
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("skills");
        let preview = install(target, Some(&root), true, true).unwrap();
        assert_eq!(preview.skill, Outcome::WouldInstall);
        assert_eq!(preview.mcp.unwrap().outcome, Outcome::WouldInstall);
        assert!(!root.exists());

        let result = install(target, Some(&root), true, false).unwrap();
        assert_eq!(result.skill_path, root.join("voicetypr/SKILL.md"));
        assert_eq!(fs::read_to_string(result.skill_path).unwrap(), SKILL);
        assert_eq!(result.skill, Outcome::Installed);
        let mcp = result.mcp.unwrap();
        assert_eq!(mcp.outcome, Outcome::Installed);
        assert!(mcp.path.starts_with(&root));
        assert!(fs::read_to_string(mcp.path).unwrap().contains("voicetypr"));

        let repeated = install(target, Some(&root), true, false).unwrap();
        assert_eq!(repeated.skill, Outcome::AlreadyInstalled);
        assert_eq!(repeated.mcp.unwrap().outcome, Outcome::AlreadyInstalled);
    }
}

#[test]
fn install_preserves_conflicting_skill_and_mcp_files() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("mcp.json");
    fs::write(&config, "some separate MCP settings").unwrap();
    let result = install(Target::Cursor, Some(dir.path()), true, false).unwrap();
    assert_eq!(result.mcp.unwrap().outcome, Outcome::ManualMerge);
    assert_eq!(
        fs::read_to_string(config).unwrap(),
        "some separate MCP settings"
    );
    fs::write(&result.skill_path, "user skill").unwrap();
    assert!(install(Target::Cursor, Some(dir.path()), false, false).is_err());
    assert_eq!(fs::read_to_string(result.skill_path).unwrap(), "user skill");
}

#[test]
fn bundled_skill_is_concise_consent_first_and_requires_reporting_confirmation() {
    assert!(SKILL.lines().count() <= 37);
    for phrase in [
        "Leave ordinary turns alone",
        "voicetypr vocabulary add",
        "last-take status --json",
        "desktop opt-in",
        "last-take retranscribe --project-root . --json",
        "two failures",
        "diagnose --bundle --repeat-term --json",
        "Always ask for explicit confirmation",
        "Never auto-report",
    ] {
        assert!(
            SKILL.contains(phrase),
            "missing skill instruction: {phrase}"
        );
    }
    assert!(SKILL.find("desktop opt-in") < SKILL.find("retranscribe --project-root"));
}

#[test]
fn audio_consent_fails_closed_and_reloads_when_revoked() {
    let dir = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    let store = app.store("settings").unwrap();
    let path = dir.path().join("settings");
    assert!(!crate::commands::settings::Settings::default().allow_agent_audio_access);
    assert!(require_consent(app.handle())
        .unwrap_err()
        .contains("Settings → Command line"));
    store.set("allow_agent_audio_access", true);
    assert!(
        !consent_allowed(app.handle()),
        "an in-memory flag alone grants nothing"
    );
    store.save().unwrap();
    assert!(consent_allowed(app.handle()));
    for replacement in [
        Some(r#"{"allow_agent_audio_access":false}"#),
        Some(r#"{"allow_agent_audio_access":"true"}"#),
        Some("{}"),
        Some("{broken"),
        None,
    ] {
        fs::write(&path, r#"{"allow_agent_audio_access":true}"#).unwrap();
        assert!(consent_allowed(app.handle()));
        if let Some(replacement) = replacement {
            fs::write(&path, replacement).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        assert!(!consent_allowed(app.handle()));
    }
    assert!(!dir.path().join("recordings").exists());
}

#[test]
fn only_saved_wavs_inside_recordings_are_candidates() {
    let dir = tempfile::tempdir().unwrap();
    assert!(open_latest(dir.path()).unwrap().is_none());
    let recordings = dir.path().join("recordings");
    fs::create_dir(&recordings).unwrap();
    fs::write(dir.path().join(SAVED), b"outside").unwrap();
    fs::write(recordings.join("upload-normalized-fake.wav"), b"upload").unwrap();
    assert!(open_latest(dir.path()).unwrap().is_none());
    let directory = fs::File::open(dir.path().join(SAVED)).unwrap();
    assert!(open_recording(&directory, &recordings, OsStr::new("../outside.wav")).is_err());
    assert!(open_recording(&directory, &recordings, dir.path().join(SAVED).as_os_str()).is_err());
    let path = recordings.join(SAVED);
    fs::write(&path, b"recording").unwrap();
    assert!(open_latest(dir.path()).unwrap().is_some());
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(MAX_AUDIO_BYTES + 1)
        .unwrap();
    assert!(open_latest(dir.path()).is_err());
}

#[cfg(unix)]
#[test]
fn audio_refuses_symlinked_directory_and_symlinked_or_hardlinked_files() {
    use std::os::unix::fs::symlink;
    let data = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join(SAVED);
    fs::write(&secret, b"private audio").unwrap();
    let recordings = data.path().join("recordings");
    symlink(outside.path(), &recordings).unwrap();
    assert!(open_latest(data.path()).is_err());
    fs::remove_file(&recordings).unwrap();
    fs::create_dir(&recordings).unwrap();
    let path = recordings.join(SAVED);
    symlink(&secret, &path).unwrap();
    assert!(open_latest(data.path()).is_err());
    fs::remove_file(&path).unwrap();
    fs::hard_link(secret, path).unwrap();
    assert!(open_latest(data.path()).is_err());
}

#[test]
fn diagnostics_only_serialize_allowlisted_metadata_and_counts() {
    use crate::{
        commands::model::ModelStatusResponse,
        writing::{CustomWord, WritingSettings},
    };
    let private = [
        "private-transcript",
        "/Users/private/secret.wav",
        "C:\\Users\\private",
        "sk-secret",
        "https://private.example/path",
        "secret-vocabulary",
        "private-window",
    ];
    let mut log = format!(
        "[2026-12-16][12:30:15][voicetypr_lib::audio::recorder][ERROR] {}\n",
        private.join(" ")
    );
    log.push_str("[2026-12-16][12:30:15][voicetypr_lib::ai::polish][WARN] ignored\n");
    log.push_str("[2026-12-16][12:30:15][voicetypr_lib::transcription::executor][ERROR] failed\n");
    let writing = WritingSettings {
        custom_words: vec![CustomWord {
            phrase: private[5].into(),
            spoken_form: Some(private[0].into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    let registry = ModelStatusResponse { models: vec![] };
    let mut bundle = Bundle::new(
        private[4],
        private[1],
        &registry,
        &writing,
        count_errors(log.as_bytes()),
    );
    bundle.tone_profile_count = 2;
    bundle.repeat_failure_threshold_hit = true;
    let output = serde_json::to_string(&bundle).unwrap();
    for forbidden in private {
        assert!(!output.contains(forbidden));
    }
    assert!(!output.contains("Users"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&output).unwrap(),
        serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"), "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH, "engine": null, "model": null,
            "local_available": false, "cloud_available": false,
            "custom_word_count": 1, "replacement_count": 0, "snippet_count": 0, "dictionary_pack_count": 0,
            "tone_profile_count": 2, "allow_agent_audio_access": false, "allow_cli_dictation": false,
            "save_recordings": false, "recent_errors": {"audio": 1, "transcription": 1, "writing": 0, "other": 0},
            "repeat_failure_threshold_hit": true
        })
    );
}

#[test]
fn latest_audio_snapshot_has_a_wav_duration_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let recordings = dir.path().join("recordings");
    fs::create_dir(&recordings).unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::create(recordings.join(SAVED), spec).unwrap();
    for _ in 0..1600 {
        wav.write_sample(0i16).unwrap();
    }
    wav.finalize().unwrap();

    let mut latest = open_latest(dir.path()).unwrap().unwrap();
    let (copy, duration) = snapshot(&mut latest).unwrap();
    let path = copy.path().to_owned();
    assert_eq!(duration, 100);
    assert!(path.exists());
    drop(copy);
    assert!(!path.exists());
    assert!(recordings.join(SAVED).exists());
}

#[test]
fn learned_dictionary_word_is_visible_idempotent_and_preserves_user_entries() {
    use crate::writing::{self, CustomWord, TermSource, WritingSettings};
    let temp = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = temp.path().to_str().unwrap().into();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    let manual = CustomWord {
        phrase: "Existing Word".into(),
        enabled: true,
        ..Default::default()
    };
    writing::save_writing_settings(
        app.handle(),
        &WritingSettings {
            custom_words: vec![manual.clone()],
            ..Default::default()
        },
    )
    .unwrap();
    let correction = super::vocabulary::AddArgs {
        word: "Parakeet".into(),
        spoken_form: Some("pair a kit".into()),
    };
    assert!(correction.save(app.handle()).unwrap());
    assert!(!correction.save(app.handle()).unwrap());
    let saved = writing::load_writing_settings(app.handle()).unwrap();
    assert_eq!(saved.custom_words.len(), 2);
    assert_eq!(saved.custom_words[0], manual);
    assert_eq!(saved.custom_words[1].source, TermSource::Learned);
    assert_eq!(saved.custom_words[1].phrase, "Parakeet");
    assert_eq!(
        saved.custom_words[1].spoken_form.as_deref(),
        Some("pair a kit")
    );
}

#[test]
fn vocabulary_private_request_authenticates_and_consumes_once() {
    let data = tempfile::tempdir().unwrap();
    let add = super::vocabulary::AddArgs {
        word: "StopInFlightGuard".into(),
        spoken_form: Some("stop in flight guard".into()),
    };
    let (expected_ack, read_ack, parsed) =
        super::vocabulary::roundtrip_private_request_for_test(data.path(), &add);
    assert_eq!(expected_ack, read_ack);
    let parsed = parsed.expect("private request must deserialize once");
    assert_eq!(parsed.word, "StopInFlightGuard");
    assert_eq!(parsed.spoken_form.as_deref(), Some("stop in flight guard"));
}

#[cfg(unix)]
#[test]
fn agent_install_rejects_symlinked_parent_directory() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), root.path().join("voicetypr")).unwrap();
    let err = super::install::install(
        super::install::Target::Claude,
        Some(root.path()),
        false,
        false,
    )
    .err()
    .expect("symlinked parent directory must be rejected");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(!outside.path().join("SKILL.md").exists());
}
