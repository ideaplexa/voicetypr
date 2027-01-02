use super::*;

#[test]
fn pressure_protects_active_takes_and_orders_only_idle_candidates() {
    use Cache::*;
    use Pressure::*;
    for (selected, alternate, main) in [
        ("whisper", Parakeet, Whisper),
        ("parakeet", Whisper, Parakeet),
    ] {
        assert_eq!(plan(Normal, selected, true).next(), None);
        for level in [Warning, Critical] {
            assert_eq!(plan(level, selected, false).next(), None);
        }
        assert_eq!(
            plan(Warning, selected, true).collect::<Vec<_>>(),
            [Polish, Light, RemoteWhisper, TinyAsr, alternate]
        );
        assert_eq!(
            plan(Critical, selected, true).collect::<Vec<_>>(),
            [Polish, Light, RemoteWhisper, TinyAsr, alternate, main]
        );
    }
    assert_eq!(
        plan(Warning, "soniox", true).collect::<Vec<_>>(),
        [Polish, Light, RemoteWhisper, TinyAsr, Whisper, Parakeet]
    );
}

#[test]
fn tinyasr_pressure_drops_two_packs_to_one_then_none() {
    use Cache::TinyAsr;
    assert_eq!(tinyasr_keep(Pressure::Warning), 1);
    assert_eq!(tinyasr_keep(Pressure::Critical), 0);
    for selected in ["whisper", "parakeet", "tinyasr", "soniox"] {
        for level in [Pressure::Warning, Pressure::Critical] {
            assert!(
                plan(level, selected, true).any(|cache| cache == TinyAsr),
                "{selected} at {level:?}"
            );
        }
    }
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

#[tokio::test(start_paused = true)]
async fn busy_pressure_retries_on_idle_unless_recovered() {
    for recovered in [false, true] {
        let (sender, events) = mpsc::unbounded_channel();
        let activity = Notify::new();
        let cancel = CancellationToken::new();
        let mut pending = Pending::new(events);
        sender.send(Pressure::Critical).unwrap();
        sender.send(Pressure::Warning).unwrap();
        assert_eq!(
            pending.next(&activity, &cancel).await,
            Some(Pressure::Critical)
        );
        pending.finish(Outcome::Deferred);
        if recovered {
            sender.send(Pressure::Normal).unwrap();
        }
        activity.notify_one();
        let retry = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            pending.next(&activity, &cancel),
        )
        .await;
        if recovered {
            assert!(retry.is_err(), "recovery must retire the pending eviction");
        } else {
            assert_eq!(retry.unwrap(), Some(Pressure::Critical));
            pending.finish(Outcome::Done);
            assert_eq!(pending.level, Pressure::Normal);
        }
    }
}
