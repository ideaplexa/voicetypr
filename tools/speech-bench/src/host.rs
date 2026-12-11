//! Host identity a frozen calibration baseline is tied to.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub os: String,
    pub arch: String,
    pub logical_cpus: u32,
    pub cpu: String,
}

pub fn fingerprint() -> Fingerprint {
    Fingerprint {
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        logical_cpus: std::thread::available_parallelism().map_or(0, |n| n.get() as u32),
        cpu: cpu_name().unwrap_or_else(|| "unknown".into()),
    }
}

#[cfg(target_os = "linux")]
fn cpu_name() -> Option<String> {
    let info = std::fs::read_to_string("/proc/cpuinfo").ok()?;
    let field = |name: &str| {
        let mut values: Vec<String> = info
            .lines()
            .filter_map(|l| l.split_once(':'))
            .filter(|(k, _)| k.trim() == name)
            .map(|(_, v)| v.trim().to_owned())
            .collect();
        values.sort();
        values.dedup();
        values.join("+")
    };
    let model = field("model name");
    if !model.is_empty() {
        return Some(model);
    }
    let parts = [
        field("CPU implementer"),
        field("CPU variant"),
        field("CPU part"),
    ];
    (!parts.iter().all(String::is_empty))
        .then(|| format!("arm impl {} var {} part {}", parts[0], parts[1], parts[2]))
}

#[cfg(target_os = "macos")]
fn cpu_name() -> Option<String> {
    let out = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok()?;
    let name = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !name.is_empty()).then_some(name)
}

#[cfg(windows)]
fn cpu_name() -> Option<String> {
    std::env::var("PROCESSOR_IDENTIFIER")
        .ok()
        .filter(|s| !s.is_empty())
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn cpu_name() -> Option<String> {
    None
}
