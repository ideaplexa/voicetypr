//! AssemblyAI speech-to-text over the v2 batch API and v3 realtime WebSocket.

pub(crate) mod rest;
pub(crate) mod ws;

pub(crate) use rest::{transcribe_diarized_typed, transcribe_typed, validate_key};

pub(crate) const DEFAULT_BASE_URL: &str = "https://api.assemblyai.com";
pub(crate) const DEFAULT_WS_ENDPOINT: &str = "wss://streaming.assemblyai.com/v3/ws";
pub(crate) const DEFAULT_MODEL: &str = "universal-3-pro";
pub(crate) const UNIVERSAL_2_MODEL: &str = "universal-2";
pub(crate) const UNIVERSAL_3_RT_MODEL: &str = "u3-rt-pro";
pub(crate) const UNIVERSAL_2_RT_MODEL: &str = "universal-streaming-multilingual";

fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost"
        || host == "::1"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

#[cfg(test)]
mod tests;
