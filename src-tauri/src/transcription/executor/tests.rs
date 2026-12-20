use super::cloud::cloud_transcription_result;
use super::local::decode_windows;
#[cfg(target_os = "macos")]
use super::policy::preparation_allowance;
use super::policy::{
    cancelled, remap_timed_out, run_local_engine_with_hard_timeout, tell_if_slow, wav_duration_ms,
    AbortOnDrop,
};
use super::resolve::{deferred_executor_route_error, should_delete_input};
use super::route::{route_engine, route_once};
use super::{
    effective_parakeet_audio_duration_ms, ensure_cloud_task_supported, watchdog_budget_for,
    LOCAL_ENGINE_TIMEOUT_GRACE, PARAKEET_PREPARING_AFTER,
};
use crate::transcription::engine_clock::EngineClock;
#[cfg(target_os = "macos")]
use crate::transcription::engines::{transcription_watchdog_budget, ActiveEngineSelection};

mod cleanup_tests;
mod cloud_tests;
mod policy_tests;
mod resolve_tests;
mod routing_tests;
mod test_support;
mod upload_tests;
mod wav_tests;
