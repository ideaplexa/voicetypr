use super::*;

#[test]
fn pressure_protects_active_takes_and_orders_only_idle_candidates() {
    use Cache::*;
    use Pressure::*;
    for (selected, alternate, main) in [
        ("whisper", Parakeet, Whisper),
        ("parakeet", Whisper, Parakeet),
    ] {
        for level in [Warning, Critical] {
            assert_eq!(plan(level, selected, false).next(), None);
        }
        assert_eq!(
            plan(Warning, selected, true).collect::<Vec<_>>(),
            [Polish, Light, RemoteWhisper, alternate]
        );
        assert_eq!(
            plan(Critical, selected, true).collect::<Vec<_>>(),
            [Polish, Light, RemoteWhisper, alternate, main]
        );
    }
    assert_eq!(
        plan(Warning, "soniox", true).collect::<Vec<_>>(),
        [Polish, Light, RemoteWhisper, Whisper, Parakeet]
    );
}

#[test]
fn thermal_backoff_only_affects_optional_work() {
    use Thermal::*;
    for (thermal, multiplier, heartbeat) in [
        (Nominal, Some(1), true),
        (Fair, Some(1), true),
        (Serious, Some(2), false),
        (Critical, None, false),
    ] {
        for low in [false, true] {
            let state = Power { low, thermal };
            assert_eq!(state.preview_multiplier(), multiplier);
            assert_eq!(state.heartbeat_allowed(), heartbeat && !low);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[tokio::test]
async fn native_watcher_shutdown_releases_the_last_sender() {
    let (sender, mut events) = mpsc::unbounded_channel();
    let watcher = native::watch(sender);
    #[cfg(target_os = "windows")]
    let watcher = watcher.expect("memory resource notifications");
    assert!(!events.is_closed());
    drop(watcher);
    // macOS runs the cancellation handler asynchronously, after pending events.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while events.recv().await.is_some() {}
    })
    .await
    .expect("watcher did not finish cancellation");
}
