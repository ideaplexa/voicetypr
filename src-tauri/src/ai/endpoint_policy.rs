//! Custom OpenAI-compatible endpoint URL and DNS resolution policy.
//!
//! Blocks non-http(s) schemes, embedded credentials/query/fragment, link-local
//! targets (`169.254.0.0/16`, `fe80::/10`, IPv4-mapped link-local), unspecified
//! addresses (`0.0.0.0`, `::`), and cleartext `http://` to public endpoints.
//! Localhost, RFC-1918 LANs, Tailscale (`100.64.0.0/10`), and private-network
//! hostnames (e.g. `*.local`, `*.lan`, `*.ts.net`, single-label LAN names) may
//! use `http://`, with DNS verification confirming every resolved IP is a
//! non-link-local private/loopback/Tailscale address before requests are sent.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EndpointResolutionError {
    Disallowed(String),
    LookupFailed(String),
}

impl fmt::Display for EndpointResolutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disallowed(msg) | Self::LookupFailed(msg) => f.write_str(msg),
        }
    }
}

/// Returns true for IPv4 link-local (`169.254.0.0/16`), IPv6 link-local
/// (`fe80::/10`), and IPv4-mapped/compatible forms of IPv4 link-local addresses.
pub(crate) fn is_link_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => {
            let mapped_link_local = v6
                .to_ipv4_mapped()
                .or_else(|| v6.to_ipv4())
                .is_some_and(|v4| v4.is_link_local());
            (0xfe80..=0xfebf).contains(&v6.segments()[0]) || mapped_link_local
        }
    }
}

fn is_unspecified_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_unspecified(),
        IpAddr::V6(v6) => {
            v6.is_unspecified()
                || v6
                    .to_ipv4_mapped()
                    .or_else(|| v6.to_ipv4())
                    .is_some_and(|v4| v4.is_unspecified())
        }
    }
}

fn is_private_or_loopback_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (octets[1] & 0xc0) == 64;
    ip.is_loopback() || ip.is_private() || is_cgnat
}

pub(crate) fn is_private_or_loopback_ip(ip: IpAddr) -> bool {
    if is_link_local_ip(ip) || is_unspecified_ip(ip) {
        return false;
    }
    match ip {
        IpAddr::V4(v4) => is_private_or_loopback_ipv4(v4),
        IpAddr::V6(v6) => {
            let is_ula = (v6.segments()[0] & 0xfe00) == 0xfc00;
            let mapped_allowed = v6
                .to_ipv4_mapped()
                .or_else(|| v6.to_ipv4())
                .is_some_and(is_private_or_loopback_ipv4);
            v6.is_loopback() || is_ula || mapped_allowed
        }
    }
}

fn is_private_network_hostname(bare_host: &str) -> bool {
    let lower = bare_host.trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    if !lower.contains('.') {
        return true;
    }
    [
        ".local",
        ".lan",
        ".home.arpa",
        ".localdomain",
        ".internal",
        ".ts.net",
    ]
    .iter()
    .any(|suffix| lower.ends_with(suffix))
}

fn is_cleartext_http_host_allowed(bare_host: &str) -> bool {
    if let Ok(ip) = bare_host.parse::<Ipv4Addr>() {
        return is_private_or_loopback_ip(IpAddr::V4(ip));
    }
    if let Ok(ip) = bare_host.parse::<Ipv6Addr>() {
        return is_private_or_loopback_ip(IpAddr::V6(ip));
    }
    is_private_network_hostname(bare_host)
}

/// Syntactic validation for a custom OpenAI-compatible base URL.
pub(crate) fn validate_custom_base_url(raw: &str) -> Result<(), String> {
    let url = reqwest::Url::parse(raw).map_err(|_| "Invalid endpoint URL".to_string())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Remove credentials, query parameters and fragments from the endpoint".into());
    }
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Endpoint must be an http(s) URL".to_string());
    }
    let Some(host) = url.host_str() else {
        return Err("Invalid endpoint URL".to_string());
    };
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare_host.parse::<Ipv4Addr>() {
        let addr = IpAddr::V4(ip);
        if is_link_local_ip(addr) || is_unspecified_ip(addr) {
            return Err("Endpoint host is not allowed".to_string());
        }
    } else if let Ok(ip) = bare_host.parse::<Ipv6Addr>() {
        let addr = IpAddr::V6(ip);
        if is_link_local_ip(addr) || is_unspecified_ip(addr) {
            return Err("Endpoint host is not allowed".to_string());
        }
    }
    if url.scheme() == "http" && !is_cleartext_http_host_allowed(bare_host) {
        return Err(
            "Use https:// for remote endpoints (http:// is only allowed for local or private network addresses)"
                .to_string(),
        );
    }
    Ok(())
}

/// Validate resolved IPs for an endpoint scheme:
/// - Always reject link-local and unspecified addresses.
/// - For cleartext `http://`, require every resolved IP to be loopback,
///   RFC-1918 private, ULA IPv6, or Tailscale CGNAT (`100.64.0.0/10`).
pub(crate) fn validate_resolved_ips_for_scheme(
    scheme: &str,
    addrs: impl IntoIterator<Item = IpAddr>,
) -> Result<(), String> {
    let mut saw_any = false;
    for ip in addrs {
        saw_any = true;
        if is_link_local_ip(ip) || is_unspecified_ip(ip) {
            return Err("Endpoint resolves to a disallowed link-local address".to_string());
        }
        if scheme == "http" && !is_private_or_loopback_ip(ip) {
            return Err(
                "Use https:// for remote endpoints (http:// is only allowed for local or private network addresses)"
                    .to_string(),
            );
        }
    }
    if scheme == "http" && !saw_any {
        return Err("Endpoint host did not resolve to any private network address".to_string());
    }
    Ok(())
}

/// Resolve the endpoint's hostname (if not an IP literal) and verify its
/// resolved IP addresses satisfy [`validate_resolved_ips_for_scheme`].
pub(crate) async fn validate_resolved_endpoint_ips(
    raw_url: &str,
) -> Result<(), EndpointResolutionError> {
    let url = reqwest::Url::parse(raw_url)
        .map_err(|_| EndpointResolutionError::Disallowed("Invalid endpoint URL".to_string()))?;
    let Some(host) = url.host_str() else {
        return Err(EndpointResolutionError::Disallowed(
            "Invalid endpoint URL".to_string(),
        ));
    };
    let scheme = url.scheme();
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(v4) = bare_host.parse::<Ipv4Addr>() {
        return validate_resolved_ips_for_scheme(scheme, [IpAddr::V4(v4)])
            .map_err(EndpointResolutionError::Disallowed);
    }
    if let Ok(v6) = bare_host.parse::<Ipv6Addr>() {
        return validate_resolved_ips_for_scheme(scheme, [IpAddr::V6(v6)])
            .map_err(EndpointResolutionError::Disallowed);
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let result = match tokio::net::lookup_host((bare_host, port)).await {
        Ok(resolved) => {
            validate_resolved_ips_for_scheme(scheme, resolved.map(|socket| socket.ip()))
                .map_err(EndpointResolutionError::Disallowed)
        }
        Err(_) => Err(EndpointResolutionError::LookupFailed(
            "Could not resolve endpoint host".to_string(),
        )),
    };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_base_url_allows_private_hostnames_and_blocks_public_cleartext_http() {
        for allowed in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:11434/v1",
            "http://[::1]:11434/v1",
            "http://192.168.1.50:1234/v1",
            "http://100.100.100.100:11434/v1",
            "http://studio.local:11434/v1",
            "http://mac-studio.lan:11434/v1",
            "http://ollama:11434/v1",
            "http://gpu-box.tail1234.ts.net:11434/v1",
            "https://api.example.com/v1",
        ] {
            assert!(
                validate_custom_base_url(allowed).is_ok(),
                "expected allowed URL: {allowed}"
            );
        }

        for denied in [
            "http://api.example.com/v1",
            "http://8.8.8.8:8080/v1",
            "http://[2606:4700::1]/v1",
            "http://169.254.169.254/latest/meta-data/",
            "https://169.254.169.254/latest/meta-data/",
            "http://[fe80::1]/v1",
            "http://[::ffff:169.254.169.254]/v1",
            "http://0.0.0.0:11434/v1",
        ] {
            assert!(
                validate_custom_base_url(denied).is_err(),
                "expected denied URL: {denied}"
            );
        }
    }

    #[test]
    fn resolved_ips_enforce_private_only_for_http_and_block_link_local_always() {
        // Private / loopback / Tailscale IPs pass for http://
        assert!(validate_resolved_ips_for_scheme(
            "http",
            [
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
                IpAddr::V4(Ipv4Addr::new(100, 80, 1, 2)),
            ]
        )
        .is_ok());

        // Public IP resolved from a .local hostname fails for http://
        assert!(validate_resolved_ips_for_scheme(
            "http",
            [IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]
        )
        .is_err());

        // Mixed private + public fails for http://
        assert!(validate_resolved_ips_for_scheme(
            "http",
            [
                IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50)),
                IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
            ]
        )
        .is_err());

        // Empty resolution fails closed for http://
        assert!(validate_resolved_ips_for_scheme("http", []).is_err());

        // Public IP passes for https://, but link-local fails for both http and https
        assert!(validate_resolved_ips_for_scheme(
            "https",
            [IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]
        )
        .is_ok());
        for scheme in ["http", "https"] {
            assert!(validate_resolved_ips_for_scheme(
                scheme,
                [IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))]
            )
            .is_err());
            assert!(validate_resolved_ips_for_scheme(
                scheme,
                [IpAddr::V6("fe80::1".parse().unwrap())]
            )
            .is_err());
            assert!(validate_resolved_ips_for_scheme(
                scheme,
                [IpAddr::V6("::ffff:169.254.169.254".parse().unwrap())]
            )
            .is_err());
        }
    }
}
