use super::routing::route;
use super::types::{Evidence, Facts, Gpu, Machine, Reason, Route};

pub(super) fn route_for(
    machine: Machine,
    language: &str,
    downloaded: &[&str],
    cloud: &[&str],
) -> Route {
    route_spoken(machine, language, &[language], downloaded, cloud)
}

pub(super) fn route_spoken(
    machine: Machine,
    language: &str,
    spoken: &[&str],
    downloaded: &[&str],
    cloud: &[&str],
) -> Route {
    let downloaded = downloaded.iter().map(|s| s.to_string()).collect();
    route(&Facts {
        machine,
        language,
        spoken,
        downloaded: &downloaded,
        cloud_keys: cloud,
        cloud_models: &[],
        cloud_allowed: !cloud.is_empty(),
    })
}

pub(super) fn best(machine: Machine, language: &str) -> (&'static str, Reason, Evidence) {
    let b = route_for(machine, language, &[], &[]).best.unwrap();
    (b.model, b.reason, b.evidence)
}

pub(super) const MAC: Machine = Machine::apple_silicon(16 << 30);
pub(super) const WINDOWS_CPU: Machine = Machine::WindowsX64 {
    gpu: Gpu::None,
    parakeet_cpu: true,
};
pub(super) const WINDOWS_GPU: Machine = Machine::WindowsX64 {
    gpu: Gpu::Usable,
    parakeet_cpu: true,
};
