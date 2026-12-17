//! Hosted Polish is unshipped. Keep legacy settings readable without a transport.
use crate::commands::license::RuntimeLicenseCache;

pub(crate) const SETTING_KEY: &str = "builtin_polish_enabled";

pub(crate) fn default_on_for_fresh_install<R: tauri::Runtime>(
    store: &tauri_plugin_store::Store<R>,
) {
    if store.get("onboarding_completed").is_none() && store.get(SETTING_KEY).is_none() {
        store.set(SETTING_KEY, serde_json::json!(false));
    }
}

pub(crate) fn active<R: tauri::Runtime>(
    _app: &tauri::AppHandle<R>,
    _own_provider_ready: bool,
) -> bool {
    false
}

pub(crate) fn eligible_first_try(
    _setting_on: bool,
    _own_provider_ready: bool,
    _licence: &RuntimeLicenseCache,
) -> bool {
    false
}

// The same unconditional denial applies during regular dictation.
pub(crate) use eligible_first_try as eligible;

#[derive(serde::Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Availability {
    OwnProvider,
    NoAccess,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::license::CachedLicense;
    use crate::license::{LicenseState, LicenseStatus};
    use tauri_plugin_store::StoreExt;

    fn ready(status: LicenseState) -> RuntimeLicenseCache {
        RuntimeLicenseCache::Ready(CachedLicense::new(LicenseStatus {
            status,
            trial_days_left: None,
            license_type: None,
            expires_at: None,
            verification_state: None,
            verification_expires_at: None,
        }))
    }

    #[test]
    fn no_licence_or_legacy_opt_in_permits_hosted_polish() {
        for cache in [
            RuntimeLicenseCache::Loading,
            RuntimeLicenseCache::Failed,
            ready(LicenseState::None),
            ready(LicenseState::Expired),
            ready(LicenseState::Trial),
            ready(LicenseState::Licensed),
        ] {
            for own in [false, true] {
                assert!(!eligible(true, own, &cache));
                assert!(!eligible_first_try(true, own, &cache));
            }
        }
    }

    #[test]
    fn fresh_installs_start_off_and_legacy_values_are_inert() {
        let dir = tempfile::tempdir().unwrap();
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context.config_mut().identifier = dir.path().to_str().unwrap().to_string();
        let app = tauri::test::mock_builder()
            .plugin(tauri_plugin_store::Builder::default().build())
            .build(context)
            .unwrap();
        let store = app.store("settings").unwrap();
        default_on_for_fresh_install(&store);
        assert_eq!(store.get(SETTING_KEY), Some(serde_json::json!(false)));
        for choice in [true, false] {
            store.set(SETTING_KEY, serde_json::json!(choice));
            default_on_for_fresh_install(&store);
            assert_eq!(store.get(SETTING_KEY), Some(serde_json::json!(choice)));
            assert!(!active(app.handle(), false));
            assert!(!active(app.handle(), true));
        }
    }
}
