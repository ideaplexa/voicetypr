//! Remote transcription server
//!
//! HTTP server that allows other Voicetypr instances to use this machine's
//! transcription capabilities. The pure wire contract lives in
//! `voicetypr_core::remote_protocol` and is re-exported here unchanged.

pub use voicetypr_core::remote_protocol::{
    host_license_refusal_message, ErrorResponse, RemoteCapabilities, RemoteModelControlSnapshot,
    RemoteModelControlUpdate, RemoteServerConfig, ShareableRemoteModelInfo, StatusResponse,
    TranscribeResponse, HOST_LICENSE_REQUIRED, HOST_LICENSE_UNVERIFIED, REMOTE_PROTOCOL_VERSION,
};

/// The host serves transcription on the hotkey's license decision.
pub(crate) fn host_license_refusal(
    state: crate::commands::audio::RecordingLicenseState,
) -> Option<&'static str> {
    use crate::commands::audio::RecordingLicenseState as State;
    match state {
        State::Ready => None,
        State::Blocked => Some(HOST_LICENSE_REQUIRED),
        State::Loading | State::CheckFailed | State::VerificationRequired => {
            Some(HOST_LICENSE_UNVERIFIED)
        }
    }
}
