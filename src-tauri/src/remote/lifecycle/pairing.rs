//! Pairing credentials are generated on demand and never persisted or logged.
use super::RemoteServerManager;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use std::net::{IpAddr, Ipv4Addr};
use tauri::{async_runtime::Mutex, State};

const UNAVAILABLE: &str = "Start password-protected sharing before pairing.";

fn hosts(addresses: impl IntoIterator<Item = IpAddr>) -> Vec<Ipv4Addr> {
    let mut hosts = Vec::new();
    for address in addresses {
        let IpAddr::V4(ip) = address else { continue };
        let tailscale = matches!(ip.octets(), [100, 64..=127, _, _]);
        if (ip.is_private() || ip.is_link_local() || tailscale) && !hosts.contains(&ip) {
            hosts.push(ip);
        }
    }
    hosts
}

fn encode(
    id: &str,
    name: &str,
    hosts: &[Ipv4Addr],
    port: u16,
    fp: &str,
    password: &str,
) -> Result<String, String> {
    if hosts.is_empty()
        || port == 0
        || password.trim().is_empty()
        || password.contains(['\r', '\n'])
        || fp.len() != 64
        || !fp.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(UNAVAILABLE.into());
    }
    // Current Expo native parsers read the long names for n, p and k.
    let body = serde_json::json!({
        "v":1, "id":id, "n":name, "h":hosts, "p":port, "fp":fp, "k":password,
        "name":name, "port":port, "password":password
    });
    let uri = format!(
        "voicetypr://pair?d={}",
        URL_SAFE_NO_PAD.encode(body.to_string())
    );
    // A version 40 QR at level L holds at most 2953 byte-mode characters.
    if uri.len() > 2953 {
        return Err("Pairing code too large.".into());
    }
    Ok(uri)
}

pub(crate) fn plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::new("mobile-pairing")
        .invoke_handler(tauri::generate_handler![
            #![plugin(mobile_pairing)]
            get_remote_pairing_qr_payload,
        ])
        .build()
}

#[tauri::command]
async fn get_remote_pairing_qr_payload(
    window: tauri::WebviewWindow,
    server_manager: State<'_, Mutex<RemoteServerManager>>,
) -> Result<String, String> {
    if window.label() != "main" {
        return Err(UNAVAILABLE.into());
    }
    let manager = server_manager.lock().await;
    payload(&manager, || {
        let interfaces = local_ip_address::list_afinet_netifas().map_err(|_| UNAVAILABLE)?;
        let addresses = hosts(interfaces.into_iter().map(|(_, ip)| ip));
        let id = crate::remote::discovery::sharing_machine_id().map_err(|_| UNAVAILABLE)?;
        Ok((id, addresses))
    })
}

impl RemoteServerManager {
    pub(crate) fn can_pair(&self) -> bool {
        self.pairing_details().is_some()
    }

    fn pairing_details(&self) -> Option<(&super::ServerHandle, &str, &str)> {
        let handle = self.handle.as_ref()?;
        if crate::enterprise_policy::current().blocks_network_sharing()
            || handle.stream_shutdown.is_cancelled()
            || !handle.task_handles.iter().any(|task| !task.is_finished())
        {
            return None;
        }
        let config = self.config.as_ref()?;
        let password = config
            .password
            .as_deref()
            .filter(|p| !p.trim().is_empty())?;
        Some((handle, &config.server_name, password))
    }
}

fn payload(
    manager: &RemoteServerManager,
    live: impl FnOnce() -> Result<(String, Vec<Ipv4Addr>), String>,
) -> Result<String, String> {
    let (handle, name, password) = manager.pairing_details().ok_or(UNAVAILABLE)?;
    let (id, addresses) = live()?;
    encode(
        &id,
        name,
        &addresses,
        handle.port,
        &handle.tls_fingerprint,
        password,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mobile_pairing_round_trip() {
        let addresses = hosts(
            [
                "127.0.0.1",
                "::1",
                "192.168.1.20",
                "100.64.0.1",
                "100.127.255.255",
                "100.128.0.1",
                "192.168.1.20",
                "8.8.8.8",
            ]
            .map(|s| s.parse().unwrap()),
        );
        let fp = "af".repeat(32);
        let uri = encode("id", "Møin", &addresses, 47843, &fp, "private").unwrap();
        let data = URL_SAFE_NO_PAD
            .decode(uri.strip_prefix("voicetypr://pair?d=").unwrap())
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(
            value["h"],
            serde_json::json!(["192.168.1.20", "100.64.0.1", "100.127.255.255"])
        );
        assert_eq!(value["fp"], fp);
        assert_eq!(value["name"], "Møin");
        assert_eq!(value["port"], 47843);
        assert_eq!(value["password"], "private");
        for (long, short) in [("password", "k"), ("port", "p"), ("name", "n")] {
            assert_eq!(value[long], value[short]);
        }
        assert!(encode("id", "name", &addresses, 47842, &fp, " ").is_err());
        assert!(encode("id", "name", &[], 47842, &fp, "private").is_err());
    }

    #[tokio::test]
    async fn only_a_live_protected_host_reads_the_current_interfaces() {
        use crate::enterprise_policy::{override_for_test, EnterprisePolicy};
        use crate::remote::transcription::TranscriptionServerConfig;
        let mut manager = RemoteServerManager::new();
        let forbidden = || panic!("must refuse before enumeration");
        assert!(payload(&manager, forbidden).is_err());
        manager.handle = Some(super::super::ServerHandle {
            stream_shutdown: Default::default(),
            tls_fingerprint: "ab".repeat(32),
            port: 47842,
            shutdown_txs: vec![],
            task_handles: vec![tokio::spawn(std::future::pending())],
            binding_results: vec![],
            discovery_handle: None,
        });
        manager.config = Some(TranscriptionServerConfig {
            server_name: "desktop".into(),
            password: None,
            model_path: Default::default(),
            model_name: "test".into(),
        });
        assert!(payload(&manager, forbidden).is_err());
        for password in ["", "   "] {
            manager.config.as_mut().unwrap().password = Some(password.into());
            assert!(manager.get_status().password_configured);
            assert!(!manager.can_pair());
            assert!(payload(&manager, forbidden).is_err());
        }
        manager.config.as_mut().unwrap().password = Some("fixture".into());
        assert!(manager.can_pair());
        let reveal = |last| {
            payload(&manager, || {
                Ok(("id".into(), vec![Ipv4Addr::new(192, 168, 0, last)]))
            })
            .unwrap()
        };
        assert!(reveal(1) != reveal(2));
        {
            let _guard = override_for_test(EnterprisePolicy {
                local_only: true,
                ..Default::default()
            });
            assert!(payload(&manager, forbidden).is_err());
        }
        manager.handle.as_ref().unwrap().stream_shutdown.cancel();
        assert!(payload(&manager, forbidden).is_err());
    }
}
