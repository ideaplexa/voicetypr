# Voicetypr architecture

Reference for how the code fits together (module map verified 2026-12-20).
The short rules agents must follow live in [`AGENTS.md`](../AGENTS.md).

## Repository map

```
src/                         React main window and vanilla DOM island
  main.tsx / App.tsx         main window; provider stack in App.tsx
  pill.tsx, pill.css         pill window — vanilla DOM, no React
  components/
    AppContainer.tsx         onboarding vs app; bootstrap/events in components/app/
    AppShell.tsx, Sidebar.tsx, navigation.ts   shell + nav (ScreenId is the route source of truth)
    tabs/TabContainer.tsx    ScreenId → screen (eager imports)
    sections/, sections/models/, onboarding/, polish/
    settings/settings-ui.tsx SettingsPage / SettingsCard / SettingRow layout kit
    ui/                      Base UI primitives (do not modify)
  contexts/                  Settings, License, ModelAvailability, ModelManagement, Readiness
  state/                     zustand stores (enhancements, upload)
  hooks/                     useRecording, useInAppRecordingHotkey, useTauriEvent, …
  lib/EventCoordinator.ts    routes backend events to main / pill / onboarding
  types.ts, types/           shared types — mirror Rust structs by hand
src-tauri/                   Rust backend (workspace: ., crates/keytrigger,
                             crates/transcript-text, crates/voicetypr-core,
                             crates/voicetypr-cloud-stt, crates/voicetypr-speech,
                             crates/vulkan-device-select)
sidecar/parakeet-swift/      macOS Parakeet engine (Swift + FluidAudio 0.17.4)
sidecar/whisper-vulkan/      Windows GPU Whisper engine (Rust + whisper-rs/Vulkan)
tools/                       standalone crates outside the desktop workspace:
                             voicetypr-mobile-ffi (C-ABI JSON FFI over voicetypr-core
                             for iOS XCFramework / Android JNI), plus cohere-speech-runtime,
                             spoken-punctuation-cli, output-guard-cli, parakeet-onnx-spike,
                             rust-speech-cpu
plans/                       plan ledger (README.md), SMOKE.md, MASTER-PLAN.md
docs/                        research, reports, reviews, this file, RELEASING.md
```

## Backend modules (`src-tauri/src/`)

| Module | Responsibility |
|---|---|
| `lib.rs` | crate root, builder wiring, command registry (`invoke_handler`), `RunEvent::Exit` teardown |
| `app_setup.rs` | `.setup(...)` bootstrap: state, managers, watchers, startup tasks, window/page event handlers |
| `app_startup.rs` | main-window visibility, startup checks/model validation, startup pill tasks |
| `app_tray.rs` | tray construction, recovery, status commands, Windows taskbar icon adaptation |
| `app_menu.rs` | macOS application menu and menu-event handling |
| `app_logging.rs` | logging filter, scrubbing formatter, file/stdout/ring targets |
| `main.rs`, `cli/` | the CLI runs before the GUI boots when argv is a CLI subcommand (`cli/mod.rs` facade + `entry.rs`, `record.rs`, `transcribe.rs`, `status.rs`, `writing.rs`) |
| `state/`, `state_machine.rs` | `AppState`, `RecordingState` and allowed transitions |
| `recording/`, `trigger/` | hotkeys (toggle, push-to-talk, tap or hold) via the `keytrigger` crate |
| `audio/` | CPAL capture (`recorder.rs`), stream tap, speech evidence, pure-Rust decode/resample/normalize (no ffmpeg) |
| `commands/` | Tauri commands by area; `commands/audio.rs` is the recording command shell, with sibling `audio_*.rs` modules for start/stop preparation, linear stop execution, lifecycle guards, outcomes, history, configuration, upload, routing, preview, LAN, cancellation, and silence handling |
| `transcription/` | engine-agnostic layer: `executor.rs` (`transcribe_with_app`), `engines.rs`, `stream.rs` (live preview contract), `capabilities.rs` |
| `recognition/` | pure engine/model routing and availability: `router.rs`, multilingual `router_v2.rs`, model selection |
| `whisper/` | in-process Whisper, model cache, decode-ahead preview, Windows GPU sidecar client |
| `parakeet/` | Parakeet sidecar process client, protocol messages, model catalog |
| `cloud_stt/` | app-side `CloudProvider` catalog, secure-store key lookup, vocabulary/normalization/generation adapters (`adapters.rs`, `soniox_app.rs`), and WS preview handoff (`ws_handoff.rs`); pure HTTP/WebSocket provider protocols, TLS connector, and `StreamingResampler` (temporary re-export debt until a neutral DSP crate) live in `crates/voicetypr-cloud-stt/src/` (Soniox under `soniox/`, Deepgram, OpenAI, Groq, Cohere, Gemini, Meta Muse, AssemblyAI) |
| `remote/` | LAN network sharing (warp HTTP server/client, UDP discovery) |
| `writing/` | post-recognition text: vocabulary, library rules, app category, Polish pipeline |
| `crates/voicetypr-core/` | Tauri-free policy shared by front ends: Polish skip gate and repair cues, app category, terminal-agent detection, browser-site classification, `ContextHint`, `EnhancementPreset`, the pure remote wire protocol (`remote_protocol`: wire types, headers, delivery-mode parsing, license-refusal messages and paste gating), the cross-device sync contract (`sync_profile`: per-entity records with Hybrid Logical Clock stamps and tombstones, deterministic migration IDs, secret-key rejection and order-independent merge; no transport or storage in the crate; the desktop's are `account/sync/`), the one-step deterministic writing facade (`deterministic`: canonical offline stages plus skip/destination decisions), and offline writing stages (spoken punctuation, voice commands, correction detection, Indic output preferences, snippet matching, language scopes, app/website rule matching, snippet/replacement/dictionary rules with the final restoration guard, and the local format stage); the app re-exports or adapts them from `ai/`, `writing/`, `remote/` and `whisper/languages.rs` |
| `local_polish/` | bundled local cleanup helper worker, verified model delivery, Labs and Light implementations |
| `ai/` | Polish providers: HTTP APIs, agent CLIs (Claude Code, pi, omp; `agent_cli.rs` shell plus `agent_cli/` runtime modules), prompts, catalog |
| `license/`, `secure_store.rs` | licensing; AES-256-GCM encrypted `secure.dat` for secrets |
| `telemetry.rs`, `product_analytics.rs` | PostHog errors and product events |
| `media/`, `menu/`, `window_manager.rs`, `utils/` | media pause, tray, window/pill placement, logging |

`tools/voicetypr-mobile-ffi/` wraps `voicetypr-core` (deterministic facade,
correction learning, `remote_protocol` wire types and constants, supported
languages) as a standalone panic-safe C-ABI JSON library
(`rlib`/`staticlib`/`cdylib`) for iOS Swift and Android JNI. It depends only on
`voicetypr-core`, `serde` and `serde_json` from its own `[workspace]`, so
building mobile/SDK artifacts never changes the desktop `src-tauri/Cargo.lock`.

Oversized files (split them as part of the 2.1 clean-core work; don't grow
them). Every original clean-core monolith in this list — and every follow-up
concentrated shell listed here — is now split (0 production files > 1,000 lines
remain). Completed splits: `remote/lifecycle.rs` (30-line facade beside
`lifecycle/manager.rs` 392, `tests.rs` 268, `tls_stream.rs` 166, `handle.rs` 94,
`status.rs` 65, and `whisper_cache.rs` 31),
`writing/settings.rs` (31-line facade beside `settings/tests.rs` 417,
`store.rs` 203, `types.rs` 171, `result.rs` 144, and `indic.rs` 95),
`trigger/engine_host.rs` (32-line facade beside `engine_host/tests.rs` 451,
`bindings.rs` 292, `planning.rs` 177, and `lifecycle.rs` 118),
`commands/settings_patch.rs` (30-line facade beside `settings_patch/store_changes.rs` 424,
`tests.rs` 360, `patch.rs` 161, `apply.rs` 48, and `store_ops.rs` 38),
`commands/audio_upload.rs` (21-line facade beside `audio_upload/pipeline.rs` 361,
`commands.rs` 217, `tests.rs` 188, `diarization.rs` 165, and `types.rs` 118),
`cli/stop_probe.rs` (37-line facade beside
`stop_probe/runner.rs` 248, `tests.rs` 199, `timeline.rs` 178, `hold.rs` 151,
`clip.rs` 102, `engine.rs` 54, `capture_tests.rs` 52, `paste.rs` 34, `args.rs` 31,
and `files.rs` 24), `remote/client.rs` (42-line facade beside
`client/requests.rs` 271, `tests.rs` 227, `error.rs` 179, `types.rs` 133,
`http.rs` 114, `transport.rs` 105, and `timeout.rs` 49), `observability.rs` (25-line facade beside
`observability/completion.rs` 288, `schema.rs` 250, `trace.rs` 233, `peeks.rs` 96,
`vocabulary.rs` 95, `startup.rs` 58, `emit.rs` 42, and `version.rs` 42), `crates/voicetypr-core/src/library_rules.rs` (28-line facade beside
`library_rules/tests.rs` 551, `replacements.rs` 286, `final_guard.rs` 169,
`rules.rs` 104, and `matching.rs` 35; the 44-line app adapter is
`writing/library_rules.rs`), `whisper/eager_final.rs` (64-line facade beside
`eager_final/capture.rs` 236, `worker.rs` 229, `types.rs` 201, `finish.rs` 195,
`pcm.rs` 154, and `telemetry.rs` 75), `commands/audio.rs` (431-line root beside
`audio_start_command.rs` 570 and `audio_stop_command.rs` 117), `secure_store.rs` (35-line facade beside
`secure_store/tests.rs` 678, `windows_identity.rs` 474, `operations.rs` 190,
`crypto.rs` 123, and `store.rs` 119), `commands/audio_history.rs` (28-line facade beside
`audio_history/rows.rs` 447, `entries.rs` 237, `audio.rs` 182, `files.rs` 153,
and `retranscription.rs` 131), `crates/voicetypr-cloud-stt/src/common.rs` (36-line facade beside
`common/openai_tests.rs` 435, `error.rs` 198, `client_tests.rs` 172, `client.rs` 149,
`error_tests.rs` 128, `openai.rs` 127, `submission.rs` 19, and `audio.rs` 9), `recognition/router.rs` (27-line facade beside
`router/tests.rs` 370, `windows_tests.rs` 325, `routing.rs` 206,
`measurements.rs` 127, `types.rs` 94, `catalog.rs` 91, and `test_support.rs` 44), `parakeet/onnx/slot.rs` (21-line facade beside
`slot/tests.rs` 676, `lifecycle.rs` 275, `transcription.rs` 232, `state.rs` 51,
and `types.rs` 30), `media/controller.rs` (158-line facade beside
`controller/darwin.rs` 467, `windows.rs` 335, `tests.rs` 185, and `now_playing.rs` 137), `recognition/router_v2.rs` (24-line facade beside
`router_v2/tests.rs` 562, `mismatch.rs` 317, `plan.rs` 285, and `types.rs` 122), `crates/voicetypr-cloud-stt/src/muse.rs` (47-line facade beside
`muse/tests.rs` 564, `transcribe.rs` 237, `transport.rs` 177, `input.rs` 144,
`validate.rs` 95, `types.rs` 76, and `protocol.rs` 61), `audio/tail_shadow.rs` (178-line facade beside
`tail_shadow_tests.rs` 561, `tail_shadow/measure.rs` 247, `route.rs` 154,
`timings.rs` 89, `load.rs` 71, and `observe.rs` 69), `commands/model.rs` (26-line facade beside
`model/downloads.rs` 576, `lifecycle.rs` 275, `catalog.rs` 241, `stream.rs` 206,
and `vocabulary.rs` 113), `crates/voicetypr-core/src/spoken_punctuation.rs` (88-line facade beside
`spoken_punctuation/rules.rs` 189, `french.rs` 139, `render.rs` 125, `apply.rs` 121,
`spanish.rs` 121, `matcher.rs` 118, `portuguese.rs` 100, `german.rs` 95,
`italian.rs` 92, `types.rs` 90, `dutch.rs` 83, `english.rs` 71, `polish.rs` 41,
`reference.rs` 23, `marks.rs` 20, and `tables.rs` 13), `parakeet/download.rs` (25-line facade beside
`download/tests.rs` 617, `transaction.rs` 424, `recovery.rs` 211,
`test_support.rs` 80, `verify.rs` 74, and `types.rs` 68), `recording/hotkeys.rs` (50-line facade beside
`hotkeys/hold_release_tests.rs` 467, `tests.rs` 426, `hold.rs` 388,
`dispatch.rs` 270, `shared.rs` 266, and `toggle.rs` 148), `whisper/transcriber.rs` (66-line facade beside
`transcriber/payload.rs` 417, `tests.rs` 394, `init.rs` 260, `gaps.rs` 170,
`decode.rs` 148, `audio.rs` 145, `support.rs` 43, and `backend.rs` 14), `writing/vocabulary.rs` (36-line facade beside
`vocabulary/context_tests.rs` 299, `soniox_tests.rs` 224, `parakeet_tests.rs` 209,
`prompts.rs` 194, `pack_priority_tests.rs` 162, `terms.rs` 123, `deepgram_tests.rs` 116,
`deepgram.rs` 104, `parakeet.rs` 87, `soniox.rs` 86, and `test_support.rs` 47), `commands/audio_stop_exec.rs` (15-line facade beside
`audio_stop_exec/transcription_task.rs` 545, `delivery.rs` 535, `execution.rs` 532,
`preparation.rs` 362, and `transcription_failure.rs` 233), `trigger/policy.rs` (58-line facade beside
`policy/store.rs` 403, `write_tests.rs` 281, `migration_tests.rs` 233,
`rule_tests.rs` 230, `verdict.rs` 188, `keys.rs` 133, `test_support.rs` 100,
and `validation.rs` 77), `commands/license.rs` (38-line facade beside
`license/status.rs` 493, `lifecycle.rs` 388, `license_tests.rs` 382,
`state.rs` 227, and `store.rs` 202), `recording/queue.rs` (84-line facade beside
`queue/core.rs` 443, `lifecycle.rs` 358, `recovery.rs` 289, `delivery.rs` 275,
`operations.rs` 215, `state.rs` 201, `admission.rs` 100, `held_store.rs` 95,
`commands.rs` 51, and `tests.rs` 819), `commands/shortcuts.rs` (112-line facade beside
`shortcuts/primary.rs` 324, `primary_replacement_tests.rs` 299,
`validation.rs` 248, `storage.rs` 228, `model.rs` 193, `action_effects.rs` 150,
`definitions.rs` 91, `lifecycle.rs` 55, `settings_commands.rs` 54, and
`dictate_and_send_tests.rs` 33), `commands/dictation_telemetry.rs` (141-line facade beside
`dictation_telemetry/failure_telemetry_tests.rs` 531, `guard.rs` 381,
`classification.rs` 259, `dictation_transport_tests.rs` 235, `events.rs` 90,
and `take_result.rs` 83), `transcription/executor.rs` (52-line facade beside
`executor/route.rs` 378, `policy.rs` 351, `tests/policy_tests.rs` 343,
`local.rs` 231, `resolve.rs` 102, `tests/upload_tests.rs` 85,
`tests/wav_tests.rs` 85, `tests/cloud_tests.rs` 78, `cloud.rs` 53,
`tests/cleanup_tests.rs` 48, `tests/routing_tests.rs` 31,
`tests/test_support.rs` 30, `tests.rs` 26, and `tests/resolve_tests.rs` 26),
`whisper/gpu_sidecar.rs` (28-line facade beside
`gpu_sidecar/tests.rs` 594, `client.rs` 534, `process.rs` 294, `protocol.rs`
236, `diagnostics.rs` 106, and `paths.rs` 82), `parakeet/manager.rs` (211-line facade beside `manager/catalog.rs`
401, `lifecycle.rs` 399, `transcription.rs` 308, `tests.rs` 300,
`client_ops.rs` 132, `nano.rs` 266, `eou.rs` 98, `light.rs` 81, `commands.rs`
66, and `cache.rs` 39), `product_analytics.rs` (626-line root beside `events.rs`
444, `tests/dictation.rs` 338, `tests/failed_consent.rs` 213,
`tests/event_worker.rs` 157, `tests/event_validation.rs` 152,
`tests/scrubber.rs` 149, `capture.rs` 106, `tests.rs` 60, `mock_sink.rs` 52,
and `exceptions.rs` 38), `writing/pipeline.rs` (38-line facade beside `pipeline/config.rs`
479, `orchestration.rs` 465, `tests_language.rs` 413, `tests_core.rs` 355,
`tests_effective_config.rs` 329, `polish.rs` 306, `tests_take.rs` 214,
`tests_shared.rs` 113, and `telemetry.rs` 73), `parakeet/sidecar.rs` (63-line
facade beside `sidecar_tests.rs` 666, `sidecar_client.rs` 476,
`sidecar_stream.rs` 394, `sidecar_process.rs` 306, `sidecar_protocol.rs` 255,
`sidecar_stream_types.rs` 187, and `sidecar_swift_log_tests.rs` 14),
`crates/voicetypr-core/src/format.rs` (489-line facade beside `format_rules.rs`
574, `format_tests_casing.rs` 393, `format_tests_stutters.rs` 389,
`format_tests_fillers.rs` 277, and `format_tests_paragraphs.rs` 274; the
163-line app adapter `writing/format.rs` keeps `format_tests_pipeline.rs` 309 and
`format_tests_transcription.rs` 79), `commands/text.rs` (667-line facade beside
`text_clipboard.rs` 671, `text_clipboard_tests.rs` 400, `text_platform.rs` 358,
and `text_tests.rs` 253), `cli/` (`cli/mod.rs` 572-line facade beside `tests.rs` 573,
`transcribe_tests.rs` 529, `record.rs` 466, `entry.rs` 376, `transcribe.rs` 345,
`status.rs` 256, and `writing.rs` 97), `recording/kept.rs` (353-line facade beside
`kept_handoff.rs` 585, `kept_store.rs` 480, `kept_tests_store.rs` 467,
`kept_tests_capture.rs` 443, `kept_retry.rs` 415, and `kept_salvage.rs` 153),
`audio/recorder.rs` (688-line shell beside `recorder_tests.rs` 732,
`recorder_stop_tests.rs` 599, `recorder_control.rs` 568,
`recorder_writer.rs` 406, `recorder_metrics.rs` 259, and
`recorder_stream.rs` 141), `commands/remote.rs` (490-line shell beside
`remote_servers.rs` 602,
`remote_settings_io.rs` 423, `remote_selection.rs` 390,
`remote_client_ops.rs` 273, `remote_tests.rs` 239, `remote_firewall.rs` 161,
`remote_store.rs` 136, `remote_removal.rs` 124, and `remote_pairing.rs` 56),
`lib.rs` (620-line bootstrap shell beside `app_setup.rs` 665,
`app_startup.rs` 520, `app_tray.rs` 236, `app_menu.rs` 127, and
`app_logging.rs` 83), `commands/ai.rs` (484-line shell beside
`ai_settings.rs` 589, `ai_keys.rs` 569, `ai_tests.rs` 528, `ai_catalog.rs`
159, and `ai_defaults_tests.rs` 23), `commands/settings.rs` (465-line shell
beside `settings_patch.rs` 1037, `settings_save.rs` 492,
`settings_store.rs` 459, `settings_schema.rs` 454, `settings_system.rs` 405,
`settings_save_tests.rs` 386, `settings_quick.rs` 268, `settings_tests.rs`
169, and `recording_settings.rs` 148), `remote/http/` (largest
`tests/transcribe_tests.rs` ~0.6k; production `transcribe.rs` ~0.4k),
`crates/voicetypr-cloud-stt/src/soniox/` (largest `transcribe.rs` ~0.7k), `ai/agent_cli.rs`
(~0.2k shell) plus `ai/agent_cli/` (largest `output.rs` ~0.8k), and
`local_polish/` (largest `labs.rs` ~0.6k).

## Dictation pipeline

1. **Hotkey** — `recording/hotkeys.rs` (`handle_toggle_mode`, `handle_ptt_mode`,
   hold-to-record) spawns `start_recording` / `stop_recording`
   (`commands/audio.rs`). In-window fallback: `useInAppRecordingHotkey.ts`.
   Hybrid (`recording/hotkeys/hybrid.rs`) starts on press. A release before
   350 ms leaves the request running hands-free. Longer presses stop their
   own take by deferred request ID and recording generation. Bare modifiers
   use `IsolatedHold` so joining a chord discards the provisional recording.
   Stored bare shortcuts keep the hold row, with `recording_mode` selecting
   Hybrid only for the primary.
2. **Start** — `start_recording -> Result<bool, String>`: validates license/mic/
   model (`validate_recording_requirements`), opens a recording generation
   (`begin_recording_generation`), `Idle → Starting → Recording`, optionally
   builds a live-preview sink factory, starts the recorder.
3. **Capture** — `audio/recorder.rs`: CPAL callback → writer thread (WAV) +
   stream tap (live preview) + level meter + silence detector + capture metrics.
4. **Stop** — `stop_recording` → `stop_recording_with_mode(.., STOP_POST_ROLL)`:
   `StopInFlightGuard`, `Recording → Stopping`, 250 ms interruptible post-roll,
   drain barrier, finalize writer and tap, `finish_capture`.
5. **Speech gate** — `audio/speech_evidence.rs::classify_speech_evidence`:
   high-confidence no-speech/no-input skips the engine.
6. **Recognition** — `transcription/executor.rs::transcribe_with_app` picks the
   engine and runs it under a timeout policy; Soniox/Deepgram may take the
   realtime WebSocket final (`take_cloud_ws_final`).
7. **Text** — `writing::process_transcription` (`writing/pipeline.rs`):
   sanitize, vocabulary and library rules, language transform, optional Polish.
8. **Deliver** — `commands/text.rs::insert_text` (clipboard + paste, clipboard
   restored); history saved.

`RecordingState`: `Idle → Starting → Recording → Stopping → Transcribing →
Idle`; any → `Error`; `Error → Idle`. Transitions happen in the
`commands/audio.rs` module tree, not in the hotkey layer.

Headless takes (`voicetypr dictate take`, `dictate_cli/take.rs`): the CLI sends
decoded samples to the running app, `audio/file_feed.rs` plays them into the
recorder's callback in place of a device, and steps 2–7 run unchanged.
`recording/headless.rs` marks the generation; the pill, sounds, media pause,
focused-app capture, voice-command keys, delivery, History, saved and kept
audio and analytics skip a marked take at their one owner, and its text and
stage timings return to the CLI. The app's recording state is real during the
take (tray, state events; the hotkey stops it like any recording).
`scripts/rc-check/` runs the release rows on it.

## Engines and live preview

| Engine | Where | Live preview | Notes |
|---|---|---|---|
| Whisper | in-process; Windows GPU via sidecar | decode-ahead re-decode | Metal on Apple Silicon; English default |
| Parakeet TDT V3 and Ultra | macOS Swift sidecar; Windows x64 in-process ONNX | decode-ahead on both (Windows: `parakeet/live_preview.rs`, loaded model on a free engine only); complete-WAV final | 25 European languages. Labs vocabulary bias on Windows for calibrated languages and on macOS V3 and Ultra for up to 25 scoped personal spellings. The Core ML sidecar compares a completed spelling with the plain path over the same audio interval |
| Parakeet Unified (EN) | Swift sidecar | native streaming | best English preview |
| Nemotron multilingual | Swift sidecar | native streaming | |
| Soniox | cloud | realtime WS (`stt-rt-v6`) | WS final authoritative; REST `stt-async-v6` fallback |
| Deepgram | cloud | realtime WS | same authority model as Soniox |
| OpenAI | cloud | final only; opt-in realtime WS (`gpt-live-transcribe`) | streams only with `openai_realtime_streaming` and Real-time words (it bills higher); REST `gpt-transcribe` by default and as fallback |
| Groq, Cohere | cloud | final only | |
| Remote (LAN) | another Voicetypr (strong host, weak client) | final only | local network only |

Windows Parakeet uses `parakeet/onnx/` with the official Microsoft CPU
`onnxruntime.dll` beside the executable, lazily loaded by verified absolute
path after CPU admission; Macs do not use ORT. `audio/vad_shadow.rs` runs
whisper.cpp Silero CPU VAD after finalization for shadow measurements.
A separate pre-gain probe runs only on V3 and Ultra recordings without
speech-like modulation that would get more than 1× gain. It exits at the first
frame scoring 0.30 or higher. A complete result below 0.30 preserves the tail
and disables FluidAudio #909 blank retries on the final decode. Gain stays
unchanged even when Silero misses quiet speech. Missing evidence keeps normal
processing. File uploads skip the probe. Speculative Parakeet overlap decodes
always skip blank retries. An empty result falls through to the normal final
decode, and the probe never discards a nonempty transcript.

Soniox v5 selections resolve to v6 and are rewritten on settings save; history
is untouched. Both transports use Bearer authentication (WS on the upgrade).
v6 emits spoken commands literally; command handling is separate from this upgrade.

Contract (`transcription/stream.rs`): `EngineStreamCapabilities::for_engine`;
events on `transcription-stream` (`Started/Partial/Final/Cancelled/Error`).
`StreamSessionGate` rejects stale sessions and non-increasing revisions, closes
after a terminal event, and the committed prefix only grows
(`assert_committed_monotonic`). Which cloud providers a take may stream to is
decided only by `CloudProvider::realtime` (`cloud_stt/ws_handoff.rs`, which also
holds the Tauri-free sink eligibility gate and stream outcome;
`commands/audio_cloud_ws.rs` wires them to the app). The pasted text is the batch
result, except for those providers, where a complete WS final (via
`CloudWsFinalRegistry`, keyed by recording generation, invalidated by dropped
frames) is authoritative.

## Settings

`Settings` lives in `src-tauri/src/commands/settings_schema.rs`, stored in the
`settings` tauri-plugin-store file. To add a field:

1. Add it to `Settings` with `#[serde(default = ..)]` (or `Option<T>`), plus the
   read arm in `get_settings` and the write arm in `save_settings`.
2. Mirror it in `src/types.ts` (`AppSettings`, same snake_case key).
3. Read it through `SettingsContext` (`useSettings` / `useSetting`).
4. Renames: read the old key as a fallback, delete it on save, and grep for
   every other reader (e.g. `play_sound_on_recording_end` →
   `play_sound_on_transcription_complete`, also read in `audio_feedback.rs`).

Secrets (cloud keys, license, remote passwords) go through `secure_store`
(`secure_set` / `secure_get`); `settings` only records flags such as
`has_password`.

Nearby-text context is independently controlled by `polish_context_enabled`
(default on, effective only with Polish on). `context_capture/` owns ephemeral,
generation-keyed macOS AX snapshots: one outstanding native worker, 250 ms capture
budget, ≤50 ms per AX IPC, and target revalidation before a provider request.
`ai/context_reference.rs` keeps reference data separate from trusted instructions
and dictionary terms. It never enters `WritingResult`, ContextHint, History or
telemetry. Custom/local endpoints use the stricter 256/256-character budget;
cloud/agent providers use 1,000/1,000, with encoded-byte caps in both cases.
Without nearby text, provider prompts and user messages retain their existing
format unchanged, including the Known terms prompt block. Only requests with a
reference append trusted reference-handling guidance and send JSON user data
with separate `transcript` and `reference` fields.
Windows reports `unsupported`; insertion-boundary behavior is unchanged.
`voicetypr context capture --dry-run --json` exposes only status/timing/counts
unless `--include-text` explicitly requests private stdout text.

## Telemetry

- PostHog EU is the single tool for coded errors and content-free usage events.
  Release only, one consent, no frontend SDK or replay. See [OBSERVABILITY.md](OBSERVABILITY.md).
- `commands/dictation_telemetry.rs` owns the completion guard for the stop and
  cancel flows. `dictation_completed` is emitted once per stopped desktop dictation, including
  cancellation, no speech, empty audio, failure, and successful delivery. It
  carries only closed categories and bounded numbers; no transcript, audio,
  clipboard, prompt, key, path, app name, or window title. `stop_to_text_ms`
  measures stop request to text ready for delivery; on paths without text it
  measures stop request to terminal outcome. `text_to_landing_ms` measures
  text ready to ordered-landing permission. `landing_to_posted_ms` measures
  that permission to native insertion, and `stop_to_posted_ms` measures the
  full stop-to-posted wait. The two posting durations are absent when no
  native post is proven; `text_to_landing_ms` may still be present for a take
  that reached ordered landing but did not post. `delivery_outcome` is the
  closed terminal delivery state (`pasted`, `copied`, `held`, `discarded`,
  `cancelled`, `failed`, or `not_attempted`). Clipboard-only delivery has
  `paste=skipped`.

PostHog dashboard definition (all insights filter to `dictation_completed`):

| Insight | Measure | Breakdowns / filters |
|---|---|---|
| Stop to text latency | p50 and p95 of `stop_to_text_ms` | `engine`, `transport`; filter `outcome=delivered` |
| Stop to posted latency | p50 and p95 of `stop_to_posted_ms`, with `text_to_landing_ms` and `landing_to_posted_ms` stage medians | `engine`, `transport`, `app_category`; filter `delivery_outcome=pasted` |
| First audio latency | p50 and p95 of `start_to_first_audio_ms` | `os`; exclude events without the property |
| Outcome mix | Count and share of events | `outcome`; optionally break down by `engine` |
| Delivery outcome mix | Count and share of events | `delivery_outcome`; optionally break down by `app_category` |
| Paste failure rate | `paste=failed` / (`paste=succeeded` + `paste=failed`) | `app_category`; exclude `paste=skipped` |

## Sidecars

- `src-tauri/build.rs` runs `sidecar/parakeet-swift/build.sh release` on every
  macOS cargo build and verifies `dist/parakeet-sidecar-<target-triple>`.
  Bundling: `tauri.macos.conf.json` (Parakeet), `tauri.windows.conf.json`
  (Vulkan sidecar + runtime installers).
- Parakeet protocol: newline JSON on stdin/stdout (`load_model`, `transcribe`,
  `start_stream` / `audio_chunk` / `finalize_stream` / `cancel_stream`,
  `download_ctc_models`, `status`, `shutdown`, …; `start_stream` takes an
  optional `language`). Self-checks: `--decode-ahead-v2-harness`,
  `--decode-ahead-token-harness`.
- Windows GPU: CI/release build `sidecar/whisper-vulkan` into
  `sidecar/whisper-vulkan/dist/whisper-vulkan-sidecar-x86_64-pc-windows-msvc.exe`.
