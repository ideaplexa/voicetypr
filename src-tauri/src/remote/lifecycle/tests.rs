use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::super::http::{count_recent_clients, prune_stale_clients, RECENT_CLIENT_WINDOW};
use super::super::transcription::{SharedServerState, TranscriptionServerConfig};
use super::handle::ServerHandle;
use super::manager::RemoteServerManager;

#[test]
fn test_server_manager_new() {
    let manager = RemoteServerManager::new();
    assert!(!manager.is_running());
    assert!(manager.get_port().is_none());
}

#[test]
fn test_sharing_status_disabled() {
    let manager = RemoteServerManager::new();
    let status = manager.get_status();

    assert!(!status.enabled);
    assert!(status.port.is_none());
    assert!(status.model_name.is_none());
    assert!(status.server_name.is_none());
    assert_eq!(status.active_connections, 0);
}

#[test]
fn sharing_status_follows_the_running_servers_model_without_a_manager_write() {
    let mut manager = RemoteServerManager::new();
    let shared = SharedServerState::new("first".into(), PathBuf::new(), "whisper".into());
    manager.shared_state = Some(shared.clone());
    manager.handle = Some(ServerHandle {
        stream_shutdown: Default::default(),
        tls_fingerprint: String::new(),
        port: 1,
        shutdown_txs: vec![],
        task_handles: vec![],
        binding_results: vec![],
        discovery_handle: None,
    });
    manager.config = Some(TranscriptionServerConfig {
        server_name: "fixture".into(),
        password: None,
        model_path: PathBuf::new(),
        model_name: "first".into(),
    });

    shared.update_model("second".into(), PathBuf::new(), "whisper".into());
    assert_eq!(manager.get_status().model_name.as_deref(), Some("second"));
}

#[tokio::test]
async fn identity_write_failure_prevents_binding() {
    let addr = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let mut manager = RemoteServerManager::new();
    manager.fail_identity_write = true;
    let result = manager
        .start(
            addr.port(),
            None,
            "fixture".into(),
            PathBuf::new(),
            "model".into(),
            "whisper".into(),
            None,
        )
        .await;
    assert_eq!(result.unwrap_err(), "storage unavailable");
    assert!(!manager.is_running());
    assert!(manager.get_config().is_none());
    assert!(std::net::TcpListener::bind(addr).is_ok());
}

#[tokio::test]
async fn test_server_start_stop() {
    let mut manager = RemoteServerManager::new();

    // Start server (no app handle needed for whisper-only test)
    let result = manager
        .start(
            47843, // Use non-default port for test
            None,
            "Test Server".to_string(),
            PathBuf::from("/fake/model.bin"),
            "test-model".to_string(),
            "whisper".to_string(),
            None,
        )
        .await;

    assert!(result.is_ok());
    assert!(manager.is_running());
    assert_eq!(manager.get_port(), Some(47843));

    let status = manager.get_status();
    assert!(status.enabled);
    assert_eq!(status.port, Some(47843));
    assert_eq!(status.model_name, Some("test-model".to_string()));
    assert_eq!(status.server_name, Some("Test Server".to_string()));

    // Stop server
    manager.stop().await;
    assert!(!manager.is_running());
    assert!(manager.get_port().is_none());

    let status = manager.get_status();
    assert!(!status.enabled);
}

#[tokio::test]
async fn test_server_restart() {
    let mut manager = RemoteServerManager::new();

    // Start first server
    manager
        .start(
            47844,
            None,
            "Server 1".to_string(),
            PathBuf::from("/model1.bin"),
            "model1".to_string(),
            "whisper".to_string(),
            None,
        )
        .await
        .unwrap();

    assert_eq!(manager.get_status().model_name, Some("model1".to_string()));

    // Start second server (should stop first)
    manager
        .start(
            47845,
            Some("password".to_string()),
            "Server 2".to_string(),
            PathBuf::from("/model2.bin"),
            "model2".to_string(),
            "whisper".to_string(),
            None,
        )
        .await
        .unwrap();

    assert_eq!(manager.get_port(), Some(47845));
    assert_eq!(manager.get_status().model_name, Some("model2".to_string()));
    assert_eq!(
        manager.get_status().server_name,
        Some("Server 2".to_string())
    );

    manager.stop().await;
}

// ── count_recent_clients unit tests ───────────────────────────────────────

#[test]
fn test_count_recent_clients_empty() {
    let mut map: HashMap<IpAddr, Instant> = HashMap::new();
    let now = Instant::now();
    assert_eq!(count_recent_clients(&mut map, now, RECENT_CLIENT_WINDOW), 0);
}

#[test]
fn test_count_recent_clients_recent_entries_counted() {
    let mut map: HashMap<IpAddr, Instant> = HashMap::new();
    let now = Instant::now();
    // Two distinct IPs seen just now — both within window
    let ip1: IpAddr = "10.0.0.1".parse().unwrap();
    let ip2: IpAddr = "10.0.0.2".parse().unwrap();
    map.insert(ip1, now);
    map.insert(ip2, now);
    assert_eq!(count_recent_clients(&mut map, now, RECENT_CLIENT_WINDOW), 2);
    // Map still holds both entries (not pruned — they're recent)
    assert_eq!(map.len(), 2);
}

#[test]
fn test_count_recent_clients_stale_entries_pruned() {
    let mut map: HashMap<IpAddr, Instant> = HashMap::new();
    let window = Duration::from_secs(60);
    let now = Instant::now();
    let stale = now.checked_sub(Duration::from_secs(120)).unwrap();

    let ip_stale: IpAddr = "192.168.1.1".parse().unwrap();
    let ip_recent: IpAddr = "192.168.1.2".parse().unwrap();
    map.insert(ip_stale, stale);
    map.insert(ip_recent, now);

    // Only the recent entry is counted; the stale one is pruned
    assert_eq!(count_recent_clients(&mut map, now, window), 1);
    // The stale IP has been removed in-place
    assert!(!map.contains_key(&ip_stale));
    assert!(map.contains_key(&ip_recent));
}

#[test]
fn test_count_recent_clients_all_stale_returns_zero() {
    let mut map: HashMap<IpAddr, Instant> = HashMap::new();
    let window = Duration::from_secs(30);
    let now = Instant::now();
    let stale = now.checked_sub(Duration::from_secs(60)).unwrap();

    map.insert("1.2.3.4".parse().unwrap(), stale);
    map.insert("5.6.7.8".parse().unwrap(), stale);

    assert_eq!(count_recent_clients(&mut map, now, window), 0);
    assert!(map.is_empty(), "all stale entries must be pruned");
}

#[test]
fn test_count_recent_clients_boundary_exactly_at_window() {
    let mut map: HashMap<IpAddr, Instant> = HashMap::new();
    let window = Duration::from_secs(300);
    let now = Instant::now();
    // Entry seen exactly `window` ago — still within boundary (elapsed == window)
    let boundary = now.checked_sub(window).unwrap_or(now);
    map.insert("10.10.10.10".parse().unwrap(), boundary);
    assert_eq!(count_recent_clients(&mut map, now, window), 1);
}

// ── prune_stale_clients unit tests ────────────────────────────────────────

#[test]
fn test_prune_stale_clients_removes_stale_keeps_recent() {
    let mut map: HashMap<IpAddr, Instant> = HashMap::new();
    let window = Duration::from_secs(60);
    let now = Instant::now();
    let stale = now.checked_sub(Duration::from_secs(120)).unwrap();

    map.insert("10.0.0.1".parse().unwrap(), stale);
    map.insert("10.0.0.2".parse().unwrap(), now);

    prune_stale_clients(&mut map, now, window);

    assert_eq!(map.len(), 1);
    assert!(map.contains_key(&"10.0.0.2".parse::<IpAddr>().unwrap()));
}

#[test]
fn test_prune_on_write_bounds_map_size() {
    // Simulate what the transcribe handler does: prune then insert.
    // Verifies that stale entries are removed before the new IP is added,
    // so the map stays bounded to distinct-recent IPs.
    let window = Duration::from_secs(60);
    let now = Instant::now();
    let stale = now.checked_sub(Duration::from_secs(120)).unwrap();

    let mut map: HashMap<IpAddr, Instant> = HashMap::new();
    // Pre-populate with stale entries from many distinct IPs
    for i in 1u8..=10 {
        map.insert(IpAddr::from([10, 0, 0, i]), stale);
    }
    assert_eq!(map.len(), 10);

    // Handler logic: prune then insert new IP
    prune_stale_clients(&mut map, now, window);
    map.insert("192.168.1.1".parse().unwrap(), now);

    // All 10 stale entries gone; only the new one remains
    assert_eq!(map.len(), 1, "map must be bounded after prune-on-write");
    assert!(map.contains_key(&"192.168.1.1".parse::<IpAddr>().unwrap()));
}
