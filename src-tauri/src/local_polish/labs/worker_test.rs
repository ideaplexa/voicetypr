use super::*;
use crate::local_polish::tests::{assert_reaped, owned_process, protocol, KEY};
use serde_json::json;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use tokio::sync::RwLock;
use tokio::time::timeout;
use wiremock::{MockServer, ResponseTemplate};

pub(in super::super) async fn missing_or_invalid_weights() {
    let root = tempfile::tempdir().unwrap();
    let labs = Labs::new(root.path()).unwrap();
    assert!(matches!(
        Worker::verified_model(&labs.delivery).await,
        Err(Reason::Denied)
    ));
    labs.set_enabled(true);
    assert!(matches!(
        Worker::verified_model(&labs.delivery).await,
        Err(Reason::Missing)
    ));
    std::fs::create_dir_all(root.path().join("local-polish/lfm25-350m-r3-q8")).unwrap();
    assert!(matches!(
        Worker::verified_model(&labs.delivery).await,
        Err(Reason::Corrupt)
    ));
}

async fn loaded(model: &Arc<RwLock<()>>, address: SocketAddrV4) -> (Loaded, u32) {
    let child = owned_process();
    let pid = child.id().unwrap();
    let lease = VerifiedModel::fixture("test-model".into(), model.clone().read_owned().await);
    let server = Server::test_server(child, address, KEY.into());
    (
        Loaded {
            server,
            _lease: lease,
            expires: CancellationToken::new(),
            gate: CancellationToken::new(),
        },
        pid,
    )
}

pub(in super::super) async fn lease_through_idle_and_reap() {
    let root = tempfile::tempdir().unwrap();
    let labs = Labs::new(root.path()).unwrap();
    labs.set_enabled(true);
    let owner = &labs.worker.slot;
    let lease = labs.delivery.fixture_lease().await;
    let child = owned_process();
    let pid = child.id().unwrap();
    let loaded = Loaded {
        server: Server::test_server(child, SocketAddrV4::new(Ipv4Addr::LOCALHOST, 2), KEY.into()),
        _lease: lease,
        expires: CancellationToken::new(),
        gate: CancellationToken::new(),
    };
    let mut slot = owner.lock().await;
    let gate = labs.worker.admission.lock().unwrap().clone().unwrap();
    Worker::park(owner, &mut slot, loaded, gate);
    assert!(!labs.delivery.fixture_can_write());
    drop(slot);
    timeout(Duration::from_secs(3), labs.delivery.remove())
        .await
        .unwrap()
        .unwrap();
    assert_reaped(pid);
    assert!(labs.delivery.fixture_can_write());
    assert!(owner.lock().await.is_none());
}

pub(in super::super) async fn slow_cold_then_warm() -> Attempt {
    let model = Arc::new(RwLock::new(()));
    let worker = Worker {
        slot: Default::default(),
        admission: Default::default(),
        mutating: Default::default(),
    };
    let owner = &worker.slot;
    let mock = MockServer::start().await;
    protocol(
        &mock,
        ResponseTemplate::new(200).set_body_json(json!({
            "content": "Hello there.", "tokens": [172,7], "stop_type": "eos", "truncated": false,
        })),
    )
    .await;
    let SocketAddr::V4(address) = *mock.address() else {
        panic!("expected a loopback IPv4 fixture")
    };
    let (child, pid) = loaded(&model, address).await;
    let slot = owner.clone().lock_owned().await;
    let gate = CancellationToken::new();
    let warm_gate = gate.clone();
    let attempt = complete_once(
        "hello there",
        &CancellationToken::new(),
        |_, phase| async move {
            phase.cold.store(true, Ordering::SeqCst);
            let _slot = Worker::warm(
                slot,
                owner.clone(),
                warm_gate,
                async move {
                    sleep(Duration::from_secs(4)).await;
                    Ok(child)
                },
                |_| Box::pin(async { true }),
            )
            .await?;
            Ok("Hello there.".into())
        },
    )
    .await;
    assert!(model.try_write().is_err());
    assert!(owner.try_lock().is_err());
    let mut warm = owner.clone().lock_owned().await;
    assert_eq!(warm.as_mut().unwrap().server.pid(), Some(pid));
    assert!(!warm.as_mut().unwrap().server.exited());
    let prompt = checked_prompt(
        PROMPT,
        LocalPolishDelivery::new(Path::new("."))
            .unwrap()
            .prompt_digest(),
    )
    .unwrap();
    let worker = &worker;
    tokio::time::resume();
    let next = complete_once(
        "hello there",
        &CancellationToken::new(),
        |deadline, phase| async move {
            worker
                .request(
                    warm,
                    Request {
                        prompt,
                        input: "hello there",
                        cancel: &CancellationToken::new(),
                        deadline,
                        phase: &phase,
                    },
                )
                .await
        },
    )
    .await;
    tokio::time::pause();
    assert_eq!(next.result(), Ok("Hello there."));
    assert!(!next.cold);
    let mut warm = owner.lock().await;
    let mut same = warm.take().unwrap();
    assert_eq!(same.server.pid(), Some(pid));
    Worker::reap(same).await;
    assert_reaped(pid);
    drop(warm);

    let (quick, quick_pid) = loaded(&model, address).await;
    let slot = owner.clone().lock_owned().await;
    let ready = Worker::warm(
        slot,
        owner.clone(),
        gate.clone(),
        async move { Ok(quick) },
        |_| Box::pin(async { true }),
    )
    .await;
    assert_eq!(ready, Err(Reason::Warming));
    let mut warm = owner.lock().await;
    let mut quick = warm.take().unwrap();
    assert_eq!(quick.server.pid(), Some(quick_pid));
    Worker::reap(quick).await;
    drop(warm);
    assert_reaped(quick_pid);

    let (stuck, pid) = loaded(&model, address).await;
    let slot = owner.clone().lock_owned().await;
    let warmup = Worker::warm(slot, owner.clone(), gate, async move { Ok(stuck) }, |_| {
        Box::pin(std::future::pending())
    });
    let start = Instant::now();
    assert!(matches!(warmup.await, Err(Reason::Timeout)));
    assert!((LOAD_CEILING..=LOAD_CEILING + Duration::from_millis(1)).contains(&start.elapsed()));
    assert!(owner.lock().await.is_none());
    assert_reaped(pid);
    attempt
}

#[tokio::test]
async fn pressure_reaps_only_a_parked_helper_without_revoking_admission() {
    let root = tempfile::tempdir().unwrap();
    let labs = Labs::new(root.path()).unwrap();
    labs.set_enabled(true);
    let model = Arc::new(RwLock::new(()));
    let (child, pid) = loaded(&model, SocketAddrV4::new(Ipv4Addr::LOCALHOST, 2)).await;
    let mut slot = labs.worker.slot.lock().await;
    let gate = labs.worker.admission.lock().unwrap().clone().unwrap();
    Worker::park(&labs.worker.slot, &mut slot, child, gate.clone());
    assert!(!labs.unload_if_idle().await);
    assert!(!slot.as_mut().unwrap().server.exited());
    drop(slot);
    assert!(labs.unload_if_idle().await);
    assert_reaped(pid);
    assert!(!gate.is_cancelled());
    assert!(model.try_write().is_ok());
    assert!(!labs.unload_if_idle().await);
}
