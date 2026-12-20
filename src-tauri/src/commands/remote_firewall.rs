/// Get the unique machine ID for this Voicetypr instance
/// Used to prevent adding self as a remote server
#[tauri::command]
pub fn get_local_machine_id() -> Result<String, String> {
    crate::remote::discovery::sharing_machine_id()
}

// ============================================================================
// Firewall Detection (macOS and Windows)
// ============================================================================

/// Firewall status for network sharing
#[derive(Debug, Clone, serde::Serialize)]
pub struct FirewallStatus {
    /// Whether the system firewall is enabled
    pub firewall_enabled: bool,
    /// Whether Voicetypr is allowed through the firewall
    pub app_allowed: bool,
    /// Whether incoming connections may be blocked
    pub may_be_blocked: bool,
}

/// Check if the system firewall may be blocking incoming connections
/// Returns firewall status to help users troubleshoot connection issues
#[tauri::command]
pub fn get_firewall_status() -> FirewallStatus {
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;

        // Check if firewall is enabled
        let firewall_enabled = Command::new("/usr/libexec/ApplicationFirewall/socketfilterfw")
            .arg("--getglobalstate")
            .output()
            .map(|output| {
                let stdout = String::from_utf8_lossy(&output.stdout);
                stdout.contains("enabled") || stdout.contains("State = 1")
            })
            .unwrap_or(false);

        if !firewall_enabled {
            return FirewallStatus {
                firewall_enabled: false,
                app_allowed: true, // No firewall means no blocking
                may_be_blocked: false,
            };
        }

        // Check if Voicetypr is in the allow list
        // The output format is:
        //   60 : /Applications/Voicetypr.app
        //              (Allow incoming connections)
        // We need to find a voicetypr entry followed by "Allow" on the next line
        let app_allowed = Command::new("/usr/libexec/ApplicationFirewall/socketfilterfw")
            .arg("--listapps")
            .output()
            .map(|output| {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let lines: Vec<&str> = stdout.lines().collect();

                // Find any line containing voicetypr and check the next line for "Allow"
                for (i, line) in lines.iter().enumerate() {
                    if line.to_lowercase().contains("voicetypr") {
                        // Check if next line contains "Allow incoming connections"
                        if let Some(next_line) = lines.get(i + 1) {
                            if next_line
                                .to_lowercase()
                                .contains("allow incoming connections")
                            {
                                return true;
                            }
                        }
                        // Also check same line in case format varies
                        if line.to_lowercase().contains("allow incoming connections") {
                            return true;
                        }
                    }
                }
                false
            })
            .unwrap_or(false);

        FirewallStatus {
            firewall_enabled: true,
            app_allowed,
            may_be_blocked: !app_allowed,
        }
    }

    #[cfg(target_os = "windows")]
    {
        // On Windows, we don't show a proactive firewall warning because:
        // 1. Windows Firewall shows its own popup when an app starts listening on a port
        // 2. We can't reliably detect if traffic is actually blocked without testing
        // 3. Checking for a rule named "Voicetypr" is unreliable - user may have clicked
        //    "Allow" in the Windows popup, which creates a rule with a different name
        //
        // If users have connection issues, they'll troubleshoot from there.
        // Showing a warning when ports aren't actually blocked is confusing.
        FirewallStatus {
            firewall_enabled: false, // Don't claim we know firewall state
            app_allowed: true,
            may_be_blocked: false, // Don't show warning on Windows
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        // On other platforms (Linux, etc.), assume no firewall issues
        // Linux firewall detection could be added later (iptables/ufw/firewalld)
        FirewallStatus {
            firewall_enabled: false,
            app_allowed: true,
            may_be_blocked: false,
        }
    }
}

/// Open the system firewall settings
#[tauri::command]
pub fn open_firewall_settings() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;

        // Try macOS Ventura+ Network > Firewall URL first
        let result = Command::new("open")
            .arg("x-apple.systempreferences:com.apple.Network-Settings.extension?Firewall")
            .spawn();

        if result.is_err() {
            // Fallback to older Security & Privacy > Firewall URL
            let result2 = Command::new("open")
                .arg("x-apple.systempreferences:com.apple.preference.security?Firewall")
                .spawn();

            if result2.is_err() {
                // Last resort: open System Settings directly
                let _ = Command::new("open")
                    .arg("-a")
                    .arg("System Settings")
                    .spawn();
            }
        }

        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        use std::process::Command;
        // Open Windows Firewall settings
        let _ = Command::new("control").arg("firewall.cpl").spawn();
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Err("Firewall settings not supported on this platform".to_string())
    }
}
