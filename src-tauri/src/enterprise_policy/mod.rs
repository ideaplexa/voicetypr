//! Local-Only Mode and the administrator's organization policy.
//!
//! The policy file and the offline license are read once per process. Every
//! outbound path asks [`current`] before it sends anything.

mod types;

#[cfg(test)]
mod tests;

pub use types::{EnterprisePolicy, EnterprisePolicySummary};

use crate::license::offline_lic::{self, OfflineLicense};
use crate::remote::lifecycle::RemoteServerManager;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use tauri::Manager;

const POLICY_FILE: &str = "policy.json";
pub(crate) const USER_SETTING_KEY: &str = "local_only_mode";

pub(crate) const CLOUD_POLISH_BLOCKED: &str =
    "Cloud Polish is off in Local-Only Mode or under your organization policy.";
pub(crate) const CLOUD_STT_BLOCKED: &str =
    "Cloud transcription is off in Local-Only Mode or under your organization policy.";
pub(crate) const NETWORK_SHARING_BLOCKED: &str =
    "Network sharing is off in Local-Only Mode or under your organization policy.";
pub(crate) const UPDATES_BLOCKED: &str =
    "Updates are off in Local-Only Mode or under your organization policy.";

/// What this machine's administrator set.
struct Machine {
    policy: EnterprisePolicy,
    license: Option<OfflineLicense>,
    /// Fixed sentences, held until the logger is running.
    warnings: Vec<String>,
}

static MACHINE: OnceLock<Machine> = OnceLock::new();
static USER_LOCAL_ONLY: AtomicBool = AtomicBool::new(false);

/// Reads an administrator policy. No file means unmanaged; a file that can't
/// be read or parsed means Local-Only Mode.
pub(crate) fn load_policy(path: &Path) -> (EnterprisePolicy, bool) {
    let parsed = match std::fs::read(path) {
        Ok(bytes) => {
            // Windows editors may write a byte order mark.
            let json = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
            serde_json::from_slice::<EnterprisePolicy>(json).ok()
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (EnterprisePolicy::default(), false)
        }
        Err(_) => None,
    };
    let invalid = parsed.is_none();
    let mut policy = parsed.unwrap_or_else(|| EnterprisePolicy {
        local_only: true,
        ..Default::default()
    });
    policy.managed = true;
    (policy, invalid)
}

#[cfg(target_os = "macos")]
fn admin_dir() -> Option<PathBuf> {
    Some(PathBuf::from("/Library/Application Support/Voicetypr"))
}

/// Asks Windows for the folder, so a user's `%ProgramData%` variable can't
/// point the app away from the administrator's policy.
#[cfg(target_os = "windows")]
fn admin_dir() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

    // SAFETY: the returned string is copied, then freed exactly once.
    let known = unsafe {
        SHGetKnownFolderPath(&FOLDERID_ProgramData, KF_FLAG_DEFAULT, None)
            .ok()
            .and_then(|raw| {
                let path = raw.to_string().ok();
                CoTaskMemFree(Some(raw.0 as *const _));
                path
            })
    };
    let base = known.unwrap_or_else(|| "C:\\ProgramData".to_string());
    Some(PathBuf::from(base).join("Voicetypr"))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn admin_dir() -> Option<PathBuf> {
    None
}

fn load_machine(admin: Option<&Path>, data: Option<&Path>, key: Option<&[u8]>) -> Machine {
    let mut warnings = Vec::new();
    let (mut policy, invalid) = admin
        .map(|dir| load_policy(&dir.join(POLICY_FILE)))
        .unwrap_or_default();
    if invalid {
        warnings.push(
            "Organization policy is unreadable or invalid; using Local-Only Mode".to_string(),
        );
    }
    let chosen = policy.offline_license_path.as_deref().map(Path::new);
    let license = offline_lic::locate(chosen, admin, data)
        .map(|path| offline_lic::load(&path, key))
        .unwrap_or(Ok(None))
        .unwrap_or_else(|error| {
            warnings.push(format!("Offline enterprise license rejected: {error:?}"));
            None
        });
    // The signature verified, so the requirement holds even after expiry.
    if license
        .as_ref()
        .is_some_and(|license| license.local_only_required)
    {
        policy.local_only = true;
    }
    Machine {
        policy,
        license,
        warnings,
    }
}

fn machine_for(data: Option<PathBuf>) -> &'static Machine {
    MACHINE.get_or_init(|| {
        // Tests never read this computer's policy.
        if cfg!(test) {
            return load_machine(None, None, None);
        }
        load_machine(
            admin_dir().as_deref(),
            data.as_deref(),
            offline_lic::embedded_public_key().as_deref(),
        )
    })
}

/// Loads the policy, the offline license and the user's own switch. Call before
/// anything can reach the network.
pub(crate) fn init(identifier: &str) {
    let data = dirs::data_dir().map(|dir| dir.join(identifier));
    if let Some(dir) = &data {
        set_user_local_only(stored_user_setting(&dir.join("settings")));
    }
    machine_for(data);
}

fn stored_user_setting(path: &Path) -> bool {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|store| store.get(USER_SETTING_KEY)?.as_bool())
        .unwrap_or(false)
}

pub(crate) fn set_user_local_only(enabled: bool) {
    USER_LOCAL_ONLY.store(enabled, Ordering::SeqCst);
}

/// Applies a saved switch at once, closing a server that is already sharing.
pub(crate) async fn apply_user_setting<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    enabled: bool,
) {
    set_user_local_only(enabled);
    if !enabled {
        return;
    }
    if let Some(server) = app.try_state::<tauri::async_runtime::Mutex<RemoteServerManager>>() {
        server.lock().await.stop().await;
    }
}

/// The user's switch adds to the administrator's policy and never loosens it.
fn effective(policy: &EnterprisePolicy, user_local_only: bool) -> EnterprisePolicy {
    let mut policy = policy.clone();
    policy.local_only |= user_local_only;
    policy
}

#[cfg(test)]
thread_local! {
    static TEST_POLICY: std::cell::RefCell<Option<EnterprisePolicy>> =
        const { std::cell::RefCell::new(None) };
}

/// Applies a policy to this test's thread until the guard drops.
#[cfg(test)]
pub(crate) fn override_for_test(policy: EnterprisePolicy) -> TestOverride {
    TEST_POLICY.with(|slot| *slot.borrow_mut() = Some(policy));
    TestOverride
}

#[cfg(test)]
pub(crate) struct TestOverride;

#[cfg(test)]
impl Drop for TestOverride {
    fn drop(&mut self) {
        TEST_POLICY.with(|slot| *slot.borrow_mut() = None);
    }
}

/// The restrictions in force now.
pub(crate) fn current() -> EnterprisePolicy {
    #[cfg(test)]
    {
        TEST_POLICY.with(|slot| slot.borrow().clone().unwrap_or_default())
    }
    #[cfg(not(test))]
    effective(
        &machine_for(None).policy,
        USER_LOCAL_ONLY.load(Ordering::SeqCst),
    )
}

/// The verified offline enterprise license, expired or not.
pub(crate) fn offline_license() -> Option<&'static OfflineLicense> {
    // Every license check comes through here, after the logger has started.
    static REPORTED: std::sync::Once = std::sync::Once::new();
    let machine = machine_for(None);
    REPORTED.call_once(|| {
        for warning in &machine.warnings {
            log::warn!("{warning}");
        }
    });
    machine.license.as_ref()
}

#[tauri::command]
pub fn get_enterprise_policy() -> EnterprisePolicySummary {
    let licensed = offline_license().is_some_and(|license| !license.expired(chrono::Utc::now()));
    EnterprisePolicySummary::new(&current(), licensed)
}
