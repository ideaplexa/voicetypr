use serde::{Deserialize, Serialize};

/// The administrator's read-only policy. An unknown key is a parse error, so a
/// misspelt restriction fails closed instead of being ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnterprisePolicy {
    /// Set by the loader whenever an administrator's policy file exists.
    pub managed: bool,
    /// Turns on every `disable_*` below.
    pub local_only: bool,
    pub disable_cloud_stt: bool,
    pub disable_cloud_polish: bool,
    pub disable_sync: bool,
    pub disable_telemetry: bool,
    pub disable_auto_update: bool,
    pub disable_network_sharing: bool,
    /// Where the offline license lives, when the administrator moved it.
    pub offline_license_path: Option<String>,
}

impl EnterprisePolicy {
    pub fn blocks_cloud_stt(&self) -> bool {
        self.local_only || self.disable_cloud_stt
    }

    pub fn blocks_cloud_polish(&self) -> bool {
        self.local_only || self.disable_cloud_polish
    }

    pub fn blocks_sync(&self) -> bool {
        self.local_only || self.disable_sync
    }

    pub fn blocks_telemetry(&self) -> bool {
        self.local_only || self.disable_telemetry
    }

    pub fn blocks_auto_update(&self) -> bool {
        self.local_only || self.disable_auto_update
    }

    pub fn blocks_network_sharing(&self) -> bool {
        self.local_only || self.disable_network_sharing
    }
}

/// What the window may know: booleans only, no paths or organization details.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct EnterprisePolicySummary {
    pub managed: bool,
    pub local_only: bool,
    /// Local-Only Mode comes from the organization, so the user can't turn it off.
    pub local_only_enforced: bool,
    pub disable_cloud_stt: bool,
    pub disable_cloud_polish: bool,
    pub disable_sync: bool,
    pub disable_telemetry: bool,
    pub disable_auto_update: bool,
    pub disable_network_sharing: bool,
    pub offline_license: bool,
}

impl EnterprisePolicySummary {
    pub(crate) fn new(
        policy: &EnterprisePolicy,
        local_only_enforced: bool,
        offline_license: bool,
    ) -> Self {
        Self {
            managed: policy.managed,
            local_only: policy.local_only,
            local_only_enforced,
            disable_cloud_stt: policy.blocks_cloud_stt(),
            disable_cloud_polish: policy.blocks_cloud_polish(),
            disable_sync: policy.blocks_sync(),
            disable_telemetry: policy.blocks_telemetry(),
            disable_auto_update: policy.blocks_auto_update(),
            disable_network_sharing: policy.blocks_network_sharing(),
            offline_license,
        }
    }
}
