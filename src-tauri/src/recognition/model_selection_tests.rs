use super::RecognitionAvailabilitySnapshot;
use crate::remote::settings::{ConnectionStatus, RemoteSettings};
#[test]
fn remote_availability_snapshot_reports_no_active_remote_as_unresolved() {
    let settings = RemoteSettings::default();

    let (remote_selected, remote_status, remote_last_checked, remote_available) =
        super::remote_availability_from_settings(Some(&settings));

    assert!(!remote_selected);
    assert_eq!(remote_status, ConnectionStatus::Unknown);
    assert_eq!(remote_last_checked, 0);
    assert!(!remote_available);
}

#[test]
fn remote_availability_snapshot_reports_structured_remote_state() {
    let mut settings = RemoteSettings::default();
    let conn = settings.add_connection(
        "192.168.1.10".to_string(),
        47842,
        None,
        Some("Remote".to_string()),
        None,
    );
    let conn_id = conn.id.clone();
    settings
        .set_active_connection(Some(conn_id.clone()))
        .unwrap();
    let active = settings
        .saved_connections
        .iter_mut()
        .find(|c| c.id == conn_id)
        .expect("active connection should exist");
    active.status = ConnectionStatus::Unknown;
    active.last_checked = 1_717_000_000_000;

    let (remote_selected, remote_status, remote_last_checked, remote_available) =
        super::remote_availability_from_settings(Some(&settings));

    assert!(remote_selected);
    assert_eq!(remote_status, ConnectionStatus::Unknown);
    assert_eq!(remote_last_checked, 1_717_000_000_000);
    assert!(!remote_available);
}

#[test]
fn any_available_is_true_when_authenticated_remote_is_available() {
    let snapshot = RecognitionAvailabilitySnapshot {
        tinyasr_available: false,
        whisper_available: false,
        parakeet_available: false,
        cloud_selected: false,
        cloud_ready: false,
        remote_selected: true,
        remote_status: ConnectionStatus::Online,
        remote_last_checked: 1,
        remote_available: true,
    };

    assert!(snapshot.any_available());
}

#[test]
fn any_available_is_false_when_remote_is_only_selected() {
    let snapshot = RecognitionAvailabilitySnapshot {
        tinyasr_available: false,
        whisper_available: false,
        parakeet_available: false,
        cloud_selected: false,
        cloud_ready: false,
        remote_selected: true,
        remote_status: ConnectionStatus::Unknown,
        remote_last_checked: 1,
        remote_available: false,
    };

    assert!(!snapshot.any_available());
}

#[test]
fn any_available_is_false_when_nothing_is_ready() {
    let snapshot = RecognitionAvailabilitySnapshot {
        tinyasr_available: false,
        whisper_available: false,
        parakeet_available: false,
        cloud_selected: false,
        cloud_ready: false,
        remote_selected: false,
        remote_status: ConnectionStatus::Unknown,
        remote_last_checked: 0,
        remote_available: false,
    };

    assert!(!snapshot.any_available());
}
