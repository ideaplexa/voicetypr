use std::future::Future;
use std::io::{self, ErrorKind, Write};
use std::pin::Pin;

use serde_json::{json, Value};

use super::project_vocab::extract_project_vocabulary;
use super::protocol::{serve, ToolExecution, ToolExecutor};
use super::tools::{
    cli_dictation_allowed, ensure_local_file_transcription, validate_audio_file_path,
    ProductionExecutor, ValidatedToolCall, DICTATE_TOOL, POLISH_TOOL, PROJECT_VOCAB_TOOL,
    SPEAK_TOOL, STATUS_TOOL, TRANSCRIBE_TOOL,
};

struct FakeExecutor {
    calls: Vec<ValidatedToolCall>,
    shutdown: bool,
}

impl FakeExecutor {
    fn new() -> Self {
        Self {
            calls: Vec::new(),
            shutdown: false,
        }
    }
}

impl ToolExecutor for FakeExecutor {
    fn call<'a>(
        &'a mut self,
        call: ValidatedToolCall,
    ) -> Pin<Box<dyn Future<Output = ToolExecution> + 'a>> {
        Box::pin(async move {
            self.calls.push(call);
            ToolExecution::Success(json!({ "ok": true }))
        })
    }

    fn shutdown<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = ()> + 'a>> {
        Box::pin(async move {
            self.shutdown = true;
        })
    }
}

async fn run_session(input: &str, executor: &mut impl ToolExecutor) -> Vec<Value> {
    let mut reader = std::io::Cursor::new(input.as_bytes().to_vec());
    let mut output = Vec::new();
    serve(&mut reader, &mut output, executor)
        .await
        .expect("MCP session should finish cleanly");
    String::from_utf8(output)
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn initialize_line(id: u64) -> String {
    format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" }
            }
        })
    )
}

fn tool_call_line(id: u64, name: &str, arguments: Value) -> String {
    format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        })
    )
}

#[tokio::test(flavor = "current_thread")]
async fn request_before_initialize_is_rejected() {
    let mut executor = FakeExecutor::new();
    let responses = run_session(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n",
        &mut executor,
    )
    .await;
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0]["error"]["code"], -32002);
    assert!(executor.shutdown);
}

#[tokio::test(flavor = "current_thread")]
async fn malformed_json_gets_parse_error() {
    let mut executor = FakeExecutor::new();
    let responses = run_session("{not json}\n", &mut executor).await;
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0]["id"], Value::Null);
    assert_eq!(responses[0]["error"]["code"], -32700);
}

#[tokio::test(flavor = "current_thread")]
async fn batch_arrays_are_invalid_requests() {
    let mut executor = FakeExecutor::new();
    let responses = run_session(
        "[{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}]\n",
        &mut executor,
    )
    .await;
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0]["error"]["code"], -32600);
}

#[tokio::test(flavor = "current_thread")]
async fn initialize_ping_and_tools_list_follow_the_mcp_lifecycle() {
    let input = format!(
        "{}{}\n{}\n{}\n",
        initialize_line(1),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" })
    );
    let mut executor = FakeExecutor::new();
    let responses = run_session(&input, &mut executor).await;
    assert_eq!(responses.len(), 3);
    assert_eq!(responses[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(
        responses[0]["result"]["capabilities"]["tools"]["listChanged"],
        false
    );
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], "voicetypr");
    assert_eq!(responses[1]["result"], json!({}));
    let tools = responses[2]["result"]["tools"].as_array().unwrap();
    let names: Vec<_> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            STATUS_TOOL,
            TRANSCRIBE_TOOL,
            DICTATE_TOOL,
            PROJECT_VOCAB_TOOL,
            SPEAK_TOOL,
            POLISH_TOOL
        ]
    );
    assert_eq!(
        tools[0]["annotations"],
        json!({
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        })
    );
    assert_eq!(
        tools[1]["annotations"],
        json!({
            "readOnlyHint": false,
            "destructiveHint": false,
            "idempotentHint": false,
            "openWorldHint": false
        })
    );
    assert_eq!(
        tools[2]["annotations"],
        json!({
            "readOnlyHint": false,
            "destructiveHint": true,
            "idempotentHint": false,
            "openWorldHint": true
        })
    );
    assert_eq!(
        tools[3]["annotations"],
        json!({
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        })
    );
    for tool in tools {
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn unknown_method_is_method_not_found() {
    let input = format!(
        "{}{}\n",
        initialize_line(1),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "resources/list" })
    );
    let mut executor = FakeExecutor::new();
    let responses = run_session(&input, &mut executor).await;
    assert_eq!(responses[1]["error"]["code"], -32601);
}

#[tokio::test(flavor = "current_thread")]
async fn unknown_tool_and_invalid_arguments_are_invalid_params() {
    let input = format!(
        "{}{}{}{}{}",
        initialize_line(1),
        tool_call_line(2, "voicetypr_missing", json!({})),
        tool_call_line(3, TRANSCRIBE_TOOL, json!({})),
        tool_call_line(4, DICTATE_TOOL, json!({ "max_seconds": 0 })),
        tool_call_line(5, DICTATE_TOOL, json!({ "max_seconds": 121 })),
    );
    let mut executor = FakeExecutor::new();
    let responses = run_session(&input, &mut executor).await;
    assert_eq!(responses.len(), 5);
    for response in &responses[1..] {
        assert_eq!(response["error"]["code"], -32602);
    }
    assert!(executor.calls.is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_notifications_are_silently_ignored() {
    let input = format!(
        "{}{}\n",
        initialize_line(1),
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": 99, "reason": "test" }
        })
    );
    let mut executor = FakeExecutor::new();
    let responses = run_session(&input, &mut executor).await;
    assert_eq!(responses.len(), 1);
    assert!(responses[0].get("result").is_some());
}

struct BrokenPipeWriter;

impl Write for BrokenPipeWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(ErrorKind::BrokenPipe, "closed"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "current_thread")]
async fn broken_pipe_exits_cleanly() {
    let mut reader = std::io::Cursor::new(initialize_line(1).into_bytes());
    let mut writer = BrokenPipeWriter;
    let mut executor = FakeExecutor::new();
    serve(&mut reader, &mut writer, &mut executor)
        .await
        .expect("broken pipe is a clean MCP shutdown");
    assert!(executor.shutdown);
}

#[tokio::test(flavor = "current_thread")]
async fn eof_after_read_only_session_never_builds_the_lazy_app() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("package.json"),
        r#"{"name":"voicetypr-test","dependencies":{"serde_json":"1"}}"#,
    )
    .unwrap();
    let input = format!(
        "{}{}\n{}\n{}",
        initialize_line(1),
        json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
        tool_call_line(
            4,
            PROJECT_VOCAB_TOOL,
            json!({ "project_root": dir.path().to_string_lossy() })
        )
    );
    let mut executor = ProductionExecutor::without_context_for_tests();
    let responses = run_session(&input, &mut executor).await;
    assert_eq!(responses.len(), 4);
    assert_eq!(responses[3]["result"]["isError"], false);
    assert!(!executor.app_was_initialized());
}

#[tokio::test(flavor = "current_thread")]
async fn eof_without_frames_exits_cleanly() {
    let mut executor = FakeExecutor::new();
    let responses = run_session("", &mut executor).await;
    assert!(responses.is_empty());
    assert!(executor.shutdown);
}

fn write(path: &std::path::Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, contents).unwrap();
}

#[test]
fn project_vocabulary_reads_only_allowlisted_manifest_terms() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("package.json"),
        r#"{
          "name": "@voicetypr/voicetypr-app",
          "dependencies": { "@scope/svelte-kit": "1", "serde_json": "1" },
          "devDependencies": { "tauri-plugin-store": "2" },
          "scripts": { "build": "x", "test": "x", "dev": "x", "start": "x", "check:types": "x" }
        }"#,
    );
    write(
        &dir.path().join("Cargo.toml"),
        r#"
[package]
name = "voicetypr-core"
[dependencies]
serde_json = "1"
parakeet-rs = "0"
[workspace]
members = []
"#,
    );
    write(
        &dir.path().join("pyproject.toml"),
        r#"[project]
name = "speech-tools"
dependencies = ["faster-whisper>=1", "numpy"]
"#,
    );
    write(
        &dir.path().join("go.mod"),
        "module example.com/voicetypr/agentbridge\n\nrequire (\n\tgithub.com/acme/grpc-gateway v1.0.0\n)\n",
    );
    write(
        &dir.path().join("README.md"),
        "# Voicetypr Architecture\n\nUse `TranscriberCache` and `write_line`.\n# Getting Started\n",
    );
    write(&dir.path().join(".env"), "SHOULD_NOT_READ=1");
    write(
        &dir.path().join("secrets.json"),
        r#"{"token":"SHOULD_NOT_READ"}"#,
    );
    write(
        &dir.path().join("src/main.rs"),
        "// `ShouldNotReadThis` must never be inspected",
    );

    let vocabulary = extract_project_vocabulary(dir.path().to_str().unwrap(), 100).unwrap();
    for expected in [
        "voicetypr-app",
        "svelte-kit",
        "serde_json",
        "tauri-plugin-store",
        "check:types",
        "voicetypr-core",
        "parakeet-rs",
        "speech-tools",
        "faster-whisper",
        "numpy",
        "agentbridge",
        "grpc-gateway",
        "Voicetypr",
        "TranscriberCache",
        "write_line",
    ] {
        assert!(
            vocabulary.terms.iter().any(|term| term == expected),
            "missing {expected} in {:?}",
            vocabulary.terms
        );
    }
    for forbidden in [
        "build",
        "test",
        "dev",
        "start",
        "SHOULD_NOT_READ",
        "ShouldNotReadThis",
    ] {
        assert!(
            !vocabulary.terms.iter().any(|term| term == forbidden),
            "read forbidden term {forbidden}"
        );
    }
    assert!(vocabulary.sources.contains(&"package.json".to_string()));
    assert!(vocabulary.sources.contains(&"Cargo.toml".to_string()));
    assert!(vocabulary.sources.contains(&"pyproject.toml".to_string()));
    assert!(vocabulary.sources.contains(&"go.mod".to_string()));
    assert!(vocabulary.sources.contains(&"README.md".to_string()));
}

#[test]
fn project_vocabulary_reads_workspace_member_manifests_confined_to_root() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("Cargo.toml"),
        r#"
[workspace]
members = ["crates/*"]
[workspace.dependencies]
serde_json = "1"
"#,
    );
    write(
        &dir.path().join("crates/keytrigger/Cargo.toml"),
        r#"[package]
name = "keytrigger"
[dependencies]
rtrb = "0"
"#,
    );
    let vocabulary = extract_project_vocabulary(dir.path().to_str().unwrap(), 100).unwrap();
    assert!(vocabulary.terms.iter().any(|term| term == "keytrigger"));
    assert!(vocabulary.terms.iter().any(|term| term == "rtrb"));
    assert!(vocabulary
        .sources
        .contains(&"crates/keytrigger/Cargo.toml".to_string()));
}

#[cfg(unix)]
#[test]
fn project_vocabulary_rejects_manifest_symlinks_outside_root() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    write(
        &outside.path().join("package.json"),
        r#"{"name":"outside-secret","dependencies":{"outsideevil":"1"}}"#,
    );
    std::os::unix::fs::symlink(
        outside.path().join("package.json"),
        dir.path().join("package.json"),
    )
    .unwrap();
    let vocabulary = extract_project_vocabulary(dir.path().to_str().unwrap(), 100).unwrap();
    assert!(!vocabulary.terms.iter().any(|term| term == "outsideevil"));
    assert!(!vocabulary.sources.contains(&"package.json".to_string()));
}

#[test]
fn project_vocabulary_enforces_file_and_term_caps() {
    let dir = tempfile::tempdir().unwrap();
    let huge = format!("{{\"name\":\"huge\"}}{}", " ".repeat(300 * 1024));
    write(&dir.path().join("package.json"), &huge);
    let vocabulary = extract_project_vocabulary(dir.path().to_str().unwrap(), 100).unwrap();
    assert!(vocabulary.terms.is_empty());
    assert!(!vocabulary.sources.contains(&"package.json".to_string()));

    let small = tempfile::tempdir().unwrap();
    write(
        &small.path().join("package.json"),
        r#"{"name":"one","dependencies":{"two":"1","three":"1","four":"1"}}"#,
    );
    let vocabulary = extract_project_vocabulary(small.path().to_str().unwrap(), 2).unwrap();
    assert_eq!(vocabulary.terms.len(), 2);
}

#[test]
fn project_vocabulary_rejects_missing_or_file_project_roots() {
    let missing = extract_project_vocabulary("/definitely/not/a/project", 100);
    assert!(missing.is_err());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("package.json");
    write(&file, r#"{"name":"x"}"#);
    assert!(extract_project_vocabulary(file.to_str().unwrap(), 100).is_err());
}

#[test]
fn project_vocabulary_filters_hashes_tokens_urls_paths_and_noise() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("README.md"),
        "# TranscriberCache\n\n`0123456789abcdef0123456789abcdef` `aB3dE5fG7hI9jK1lM3nO5pQ7` `https://example.com/path` `../secret` `sk-test-not-a-real-key` `AKIAEXAMPLEEXAMPLE` `ok` `TranscriberCache`\n",
    );
    let vocabulary = extract_project_vocabulary(dir.path().to_str().unwrap(), 100).unwrap();
    assert_eq!(vocabulary.terms, vec!["TranscriberCache"]);
}

#[test]
fn transcribe_file_validation_rejects_missing_directory_empty_and_unsupported_paths() {
    let dir = tempfile::tempdir().unwrap();
    assert!(validate_audio_file_path(&dir.path().join("missing.wav").to_string_lossy()).is_err());

    let unsupported = dir.path().join("audio.txt");
    write(&unsupported, "not audio");
    assert!(validate_audio_file_path(&unsupported.to_string_lossy()).is_err());

    let directory = dir.path().join("folder.wav");
    std::fs::create_dir(&directory).unwrap();
    assert!(validate_audio_file_path(&directory.to_string_lossy()).is_err());

    let empty = dir.path().join("empty.wav");
    write(&empty, "");
    assert!(validate_audio_file_path(&empty.to_string_lossy()).is_err());
}

#[test]
fn transcribe_file_local_only_guard_rejects_cloud_and_remote_selection() {
    assert!(ensure_local_file_transcription("stt-async-v6", None, false).is_err());
    assert!(ensure_local_file_transcription("x", Some("soniox"), false).is_err());
    assert!(ensure_local_file_transcription("base", Some("whisper"), true).is_err());
    assert!(ensure_local_file_transcription("base", Some("whisper"), false).is_ok());
    assert!(
        ensure_local_file_transcription("parakeet-tdt-0.6b-v3", Some("parakeet"), false).is_ok()
    );
}

#[test]
fn dictate_consent_gate_defaults_to_off_without_touching_microphone() {
    let dir = tempfile::tempdir().unwrap();
    let mut context = tauri::test::mock_context(tauri::test::noop_assets());
    context.config_mut().identifier = dir.path().to_str().unwrap().to_string();
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_store::Builder::default().build())
        .build(context)
        .unwrap();
    assert!(!cli_dictation_allowed(app.handle()));
    use tauri::Manager;
    use tauri_plugin_store::StoreExt;
    let store = app.store("settings").unwrap();
    store.set("allow_cli_dictation", json!(true));
    store.save().unwrap();
    assert!(cli_dictation_allowed(app.handle()));

    // Simulate desktop app revoking consent on disk while MCP stays alive.
    let settings_path = app.path().app_data_dir().unwrap().join("settings");
    std::fs::write(&settings_path, r#"{"allow_cli_dictation":false}"#).unwrap();
    assert!(
        !cli_dictation_allowed(app.handle()),
        "revoking allow_cli_dictation on disk must immediately deny MCP dictation"
    );
}

#[test]
fn orphaned_mcp_recordings_are_swept_on_reset() {
    let data = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let recordings = crate::recording::file_jobs::cli_directory(data.path()).unwrap();
    let orphan = recordings.join("mcp-recording-20261216000000000_deadbeef.wav");
    std::fs::write(&orphan, b"RIFF").unwrap();
    assert!(orphan.exists());

    let removed = crate::recording::file_jobs::sweep(
        data.path(),
        temp.path(),
        &std::collections::HashSet::new(),
        std::time::SystemTime::now(),
        true,
    )
    .unwrap();
    assert_eq!(removed, 1);
    assert!(
        !orphan.exists(),
        "orphaned mcp-recording-*.wav must be deleted by file_jobs cleanup"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn project_vocabulary_tool_result_wraps_success_and_runtime_errors() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("package.json"),
        r#"{"name":"voicetypr-test","dependencies":{"serde_json":"1"}}"#,
    );
    let input = format!(
        "{}{}{}",
        initialize_line(1),
        tool_call_line(
            2,
            PROJECT_VOCAB_TOOL,
            json!({ "project_root": dir.path().to_string_lossy(), "max_terms": 20 })
        ),
        tool_call_line(
            3,
            PROJECT_VOCAB_TOOL,
            json!({ "project_root": dir.path().join("missing").to_string_lossy() })
        )
    );
    let mut executor = ProductionExecutor::without_context_for_tests();
    let responses = run_session(&input, &mut executor).await;
    assert_eq!(responses.len(), 3);

    let success = &responses[1]["result"];
    assert_eq!(success["isError"], false);
    let payload: Value =
        serde_json::from_str(success["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(payload["terms"]
        .as_array()
        .unwrap()
        .iter()
        .any(|term| term == "serde_json"));
    assert!(payload["sources"]
        .as_array()
        .unwrap()
        .iter()
        .any(|source| source == "package.json"));
    assert!(payload.get("project_root").is_some());

    let failure = &responses[2]["result"];
    assert_eq!(failure["isError"], true);
    let payload: Value =
        serde_json::from_str(failure["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(payload["error"].as_str().unwrap().contains("project_root"));
    assert!(!executor.app_was_initialized());
}

#[tokio::test(flavor = "current_thread")]
async fn wrong_argument_types_and_unexpected_fields_are_invalid_params() {
    let input = format!(
        "{}{}{}{}",
        initialize_line(1),
        tool_call_line(2, DICTATE_TOOL, json!({ "max_seconds": "30" })),
        tool_call_line(3, PROJECT_VOCAB_TOOL, json!({ "project_root": 42 })),
        tool_call_line(4, STATUS_TOOL, json!({ "unexpected": true }))
    );
    let mut executor = FakeExecutor::new();
    let responses = run_session(&input, &mut executor).await;
    assert_eq!(responses.len(), 4);
    for response in &responses[1..] {
        assert_eq!(response["error"]["code"], -32602);
    }
    assert!(executor.calls.is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn unsupported_initialize_version_negotiates_latest_supported_version() {
    let input = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "1999-01-01" }
        })
    );
    let mut executor = FakeExecutor::new();
    let responses = run_session(&input, &mut executor).await;
    assert_eq!(responses[0]["result"]["protocolVersion"], "2025-03-26");
}

mod agent_tools;

mod polish_dispatch;
