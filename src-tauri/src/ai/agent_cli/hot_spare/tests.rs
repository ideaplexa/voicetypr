use super::super::{
    policy::InputMode, private_input::cold_spawn_and_collect, resolution::RESOLVED_PATH,
};
use super::*;
use std::os::unix::fs::PermissionsExt;

fn fake_binary(script: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("claude");
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    (dir, path)
}

fn argv() -> Vec<String> {
    [
        "--print",
        "--output-format",
        "json",
        "--model",
        "sonnet",
        "--effort",
        "low",
        "--system-prompt",
        "polish",
    ]
    .map(str::to_string)
    .to_vec()
}

#[tokio::test]
async fn consumed_spares_are_fresh_isolated_conversations() {
    let (_dir, binary) = fake_binary(
        r#"
[ "$(find . -mindepth 1 | wc -l | tr -d ' ')" = 0 ] || exit 9
count=0
while IFS= read -r input; do
    count=$((count + 1))
    printf '{"type":"assistant","content":"ignore me"}\n'
    printf '{"type":"result","result":"%s:%s"}\n' "$$" "$count"
done
"#,
    );
    let spare = HotSpare::default();
    let args = argv();
    spare.warm(&binary, &args).await;
    let first = spare
        .take_and_run(&binary, &args, "one")
        .await
        .unwrap()
        .unwrap();
    assert!(first.ends_with(":1"));
    assert!(spare.take_and_run(&binary, &args, "two").await.is_none());
    spare.warm(&binary, &args).await;
    let second = spare
        .take_and_run(&binary, &args, "two")
        .await
        .unwrap()
        .unwrap();
    assert!(second.ends_with(":1"));
    assert_ne!(first, second);
}

#[tokio::test]
async fn stream_flags_preserve_cold_arguments_and_encode_input() {
    let (_dir, binary) = fake_binary(
        r#"
[ "$1" = --print ] && [ "$2" = --output-format ] && [ "$3" = stream-json ] || exit 9
[ "$4" = --model ] && [ "$5" = sonnet ] && [ "$6" = --effort ] && [ "$7" = low ] || exit 9
[ "$8" = --system-prompt-file ] && [ "$(cat "$9")" = polish ] || exit 9
shift 9
[ "$1" = --input-format ] && [ "$2" = stream-json ] && [ "$3" = --verbose ] || exit 9
IFS= read -r input
case "$input" in *'"type":"user"'* ) ;; *) exit 9 ;; esac
printf '{"type":"result","result":"ok"}\n'
"#,
    );
    let spare = HotSpare::default();
    let args = argv();
    spare.warm(&binary, &args).await;
    assert_eq!(
        spare
            .take_and_run(&binary, &args, "quoted \" text\nline")
            .await
            .unwrap()
            .unwrap(),
        "ok"
    );
}

#[tokio::test]
async fn generic_prefetch_preserves_exact_prompt_and_requests_still_match_exactly() {
    let (_dir, binary) =
        fake_binary("IFS= read -r input\nprintf '{\"type\":\"result\",\"result\":\"ok\"}\\n'");
    let spare = HotSpare::default();
    let mut exact = argv();
    *exact.last_mut().unwrap() = "polish in delivered language".to_string();
    let generic = argv();
    spare.warm(&binary, &exact).await;
    let generation = spare.generation();
    spare.warm(&binary, &generic).await;
    assert_eq!(spare.generation(), generation);
    assert!(spare
        .shared
        .lock()
        .spare
        .as_ref()
        .unwrap()
        .matches(&binary, &exact));
    assert_eq!(
        spare
            .take_and_run(&binary, &exact, "text")
            .await
            .unwrap()
            .unwrap(),
        "ok"
    );

    spare.warm(&binary, &exact).await;
    spare.warm(&binary, &generic).await;
    assert!(spare
        .take_and_run(&binary, &generic, "text")
        .await
        .is_none());
    assert!(spare.shared.lock().spare.is_none());
    assert!(spare.take_and_run(&binary, &exact, "text").await.is_none());
}

#[tokio::test]
async fn mismatches_invalidation_and_expiration_discard_spares() {
    let (_dir, binary) =
        fake_binary("IFS= read -r input\nprintf '{\"type\":\"result\",\"result\":\"ok\"}\\n'");
    let spare = HotSpare::default();
    let args = argv();
    spare.warm(&binary, &args).await;
    let mut changed = args.clone();
    changed.push("--different-capability".to_string());
    assert!(spare
        .take_and_run(&binary, &changed, "text")
        .await
        .is_none());
    assert!(spare.take_and_run(&binary, &args, "text").await.is_none());
    spare.warm(&binary, &args).await;
    spare.clone().invalidate();
    assert!(spare.take_and_run(&binary, &args, "text").await.is_none());
    spare.warm(&binary, &args).await;
    spare.shared.lock().spare.as_mut().unwrap().created = Instant::now() - IDLE_EXPIRY;
    assert!(spare.take_and_run(&binary, &args, "text").await.is_none());
    spare.warm(&binary, &args).await;
    assert!(spare
        .take_and_run(&binary.with_extension("other"), &args, "text")
        .await
        .is_none());
}

#[tokio::test]
async fn crash_timeout_and_oversized_output_return_errors() {
    for (script, times_out) in [
        ("IFS= read -r input\nexit 7", false),
        ("IFS= read -r input\nexec sleep 30", true),
        ("IFS= read -r input\nhead -c 140000 /dev/zero", false),
    ] {
        let (_dir, binary) = fake_binary(script);
        let mut args = argv();
        let index = args
            .iter()
            .position(|arg| arg == "--system-prompt")
            .unwrap()
            + 1;
        args[index] = "SYSTEM_CANARY_082".to_string();
        let spare = Prepared::spawn(&binary, &args).await.unwrap();
        let error = spare.run("text", Duration::from_secs(1)).await.unwrap_err();
        if times_out {
            assert!(matches!(error.error, AiProviderError::Timeout));
        } else {
            assert!(!matches!(error.error, AiProviderError::Timeout));
        }
    }
}

#[tokio::test]
async fn prepared_prompt_files_are_private_and_removed_on_every_exit() {
    for mode in ["success", "error", "timeout", "cancel", "invalidate"] {
        let body = match mode {
            "success" => "IFS= read -r input\nprintf '{\"type\":\"result\",\"result\":\"ok\"}\\n'",
            "error" => "IFS= read -r input\nexit 7",
            _ => "IFS= read -r input\nexec sleep 30",
        };
        let (_dir, binary) = fake_binary(body);
        let spare = Prepared::spawn(&binary, &argv()).await.unwrap();
        let path = spare.prompt_files.as_ref().unwrap().path().to_path_buf();
        assert_eq!(std::fs::read_dir(&path).unwrap().count(), 1);
        match mode {
            "invalidate" => drop(spare),
            "cancel" => {
                assert!(tokio::time::timeout(
                    Duration::from_millis(100),
                    spare.run("TRANSCRIPT_CANARY_082", Duration::from_secs(30))
                )
                .await
                .is_err());
            }
            _ => {
                let timeout = if mode == "timeout" {
                    Duration::from_millis(100)
                } else {
                    Duration::from_secs(2)
                };
                let result = spare.run("TRANSCRIPT_CANARY_082", timeout).await;
                assert_eq!(result.is_ok(), mode == "success");
            }
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while path.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("prepared prompt directory must be removed after cleanup");
    }
}

#[tokio::test]
#[serial_test::serial]
async fn invalidation_rejects_pending_and_pre_discovery_generations() {
    let (_dir, binary) = fake_binary("IFS= read -r input");
    let spare = HotSpare::default();
    let args = argv();
    let generation = spare.generation();
    spare.invalidate();
    spare.warm_if_current(&binary, &args, generation).await;
    assert!(spare.shared.lock().spare.is_none());

    // Hold the existing async PATH cache lock to suspend warming before spawn.
    let cache = RESOLVED_PATH.get_or_init(|| tokio::sync::Mutex::new(None));
    let cache_guard = cache.lock().await;
    let warm = spare.warm(&binary, &args);
    tokio::pin!(warm);
    tokio::select! {
        biased;
        _ = &mut warm => panic!("warm should wait for the PATH cache"),
        _ = std::future::ready(()) => {}
    }
    spare.invalidate();
    drop(cache_guard);
    warm.await;
    assert!(spare.shared.lock().spare.is_none());
}

#[tokio::test]
async fn hot_error_allows_fresh_cold_fallback_with_original_text() {
    let (_dir, binary) = fake_binary(
        r#"
if [ "$3" = stream-json ]; then
    IFS= read -r input
    printf '{"type":"result","is_error":true,"result":"hot failure"}\n'
else
    input=$(cat)
    [ "$input" = 'original text' ] || exit 9
    printf '{"type":"result","result":"cold success"}\n'
fi
"#,
    );
    let spare = HotSpare::default();
    let args = argv();
    spare.warm(&binary, &args).await;
    assert!(spare
        .take_and_run(&binary, &args, "original text")
        .await
        .unwrap()
        .is_err());
    let result = cold_spawn_and_collect(
        &CLAUDE_CODE_SPEC,
        &binary,
        &args,
        InputMode::Stdin,
        "original text",
        CLAUDE_CODE_SPEC.output,
    )
    .await
    .unwrap();
    assert_eq!(result, "cold success");
    assert!(spare
        .take_and_run(&binary, &args, "next text")
        .await
        .is_none());
}

#[tokio::test]
async fn warm_timeout_preserves_budget_for_successful_cold_fallback() {
    let (_dir, binary) = fake_binary(
        r#"
if [ "$3" = stream-json ]; then
    IFS= read -r input
    exec sleep 30
else
    input=$(cat)
    [ "$input" = 'original text' ] || exit 9
    printf '{"type":"result","result":"cold success"}\n'
fi
"#,
    );
    let spare = HotSpare::default();
    let args = argv();
    spare.warm(&binary, &args).await;
    let started = Instant::now();
    let error = spare
        .take_and_run_with_budget(&binary, &args, "original text", Duration::from_millis(50))
        .await
        .unwrap()
        .unwrap_err();
    assert!(matches!(error.error, AiProviderError::Timeout));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(
        cold_spawn_and_collect(
            &CLAUDE_CODE_SPEC,
            &binary,
            &args,
            InputMode::Stdin,
            "original text",
            CLAUDE_CODE_SPEC.output,
        )
        .await
        .unwrap(),
        "cold success"
    );
    assert!(spare.shared.lock().spare.is_none());
}

#[tokio::test]
async fn dropping_request_future_kills_descendants() {
    let markers = TempDir::new().unwrap();
    let ready = markers.path().join("ready");
    let survivor = markers.path().join("survivor");
    let (_dir, binary) = fake_binary(&format!(
        "(sleep 1; printf survived > '{}') &\nprintf ready > '{}'\nIFS= read -r input\nwait",
        survivor.display(),
        ready.display(),
    ));
    let spare = HotSpare::default();
    let args = argv();
    spare.warm(&binary, &args).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !ready.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    {
        let run = spare.take_and_run(&binary, &args, "text");
        tokio::pin!(run);
        tokio::select! {
            biased;
            _ = &mut run => panic!("fake CLI should remain pending"),
            _ = std::future::ready(()) => {}
        }
    }
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(
        !survivor.exists(),
        "cancelled CLI descendant must not survive"
    );
    assert!(spare.shared.lock().spare.is_none());
}

#[test]
fn only_result_events_are_parsed_and_provider_errors_are_preserved() {
    assert!(parse_result_line(br#"{"type":"assistant","content":"wrong"}"#).is_none());
    assert!(
        parse_result_line(br#"{"type":"result","is_error":true,"result":"failure"}"#)
            .unwrap()
            .is_err()
    );
}
