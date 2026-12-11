# Observability (plan 080 O1)

PostHog Cloud EU is the only telemetry destination. The release build embeds
the existing POSTHOG_PROJECT_TOKEN ingestion token. Debug builds create no
client, install no remote panic hook, and send nothing. This is not a frontend
SDK: there is no autocapture, identify, replay, session recording, breadcrumb,
request capture, AI prompt capture, or operational log upload.

The pinned posthog-rs 0.22.0 supports manual exceptions with error-tracking
(minimum 0.12.0) and opt-in panic capture with init_global (minimum 0.15.0).
We enable the feature on the existing version and use one global client.
Sources: the installed crate's CHANGELOG.md and
[official Rust SDK](https://github.com/PostHog/posthog-rs/tree/v0.22.0).

## Consent and privacy

The one pre-ticked consent reads:

> Share anonymous crash reports and usage numbers — never your words, audio or app content.

“What’s shared” explains device categories, choices, outcomes, speed/count
numbers, coded crash locations, and random IDs. Settings → Privacy uses the
same choice. Declining or deferring closes the shared gate immediately.
Re-enabling works in the same session; no restart is required.

Persistence uses telemetry_enabled and telemetry_install_id, plus
privacy_consent_version=2 for acknowledgement. Migration reads the old
analytics_enabled and crash preference (formerly also telemetry_enabled;
crash_reporting_enabled is recognized too). If either is explicitly false,
sharing stays off. An acknowledged new choice can enable both. Saves delete
analytics_enabled, analytics_install_id and crash_reporting_enabled. A valid
old PostHog UUID is preferred to the former crash UUID; opt-out deletes IDs.
Generic settings saves migrate stored consent, preserving opt-outs and never
acknowledging on behalf of the user or applying a stale form's consent value.

Never send words, audio, clipboard, prompts, provider response bodies, keys,
file paths, app names, window titles, email, URLs, IPs, or CPU/device brands.
App category is an enum. Model IDs must match the maintained model catalogue
or fixed buckets. Language codes come from the closed language catalogue;
unknown codes become other. Durations are bounded. Installation and dictation
UUIDs are random v4 IDs, never content-derived. Dictation IDs are properties,
not person IDs. Person profiles and GeoIP enrichment are disabled.

Every queued event and exception carries its acceptance consent epoch. The
SDK's batch-building `before_send` hook strips exactly its pinned enrichment
keys, checks that epoch and rebuilds the approved payload. posthog-rs 0.22.0
has no hook between batch serialization and HTTP dispatch. Revocation closes
the gate, advances the epoch, clears peek counts and synchronously flushes:
pending items are dropped while consent stays off, before the dedicated consent
command can re-enable it. Captures enqueued late still carry the revoked epoch.

Residual window: at most the worker's one batch (maximum 20 events) already
past `before_send` can make its single HTTP attempt after revocation, even if
HTTP had not started yet. This includes serialization/compression and request
setup between the last epoch check and dispatch, then the HTTP request's
5-second timeout. Synchronous revocation waits for that attempt and the queue
drain; this is not a guarantee of a 5-second total revocation latency. Retries
are disabled. Peek counters validate their epoch on increment, flush and event
acceptance, so old counts cannot be relabeled under a later opt-in.

Exceptions pass through telemetry::capture_error(code, context), at most
three captures per code per process. The helper supplies only AppError with
a fixed code/value, fingerprint, level, closed provider/code context and the
dictation UUID. The before_send scrubber rebuilds the entire event. It drops
exception chains, source context, locals, debug images and absolute paths.
Resolved function names and crate-relative source locations remain.
Dependency frames are marked out of app using in_app_exclude_paths.
Release line tables and strip="none" remain enabled.

Panic payloads never enter our coded event or local logs. The SDK's opt-in
hook is enabled; a chained coded hook snapshots consent and trace ID, supplies
only panic plus the compiler location, then invokes the SDK's bounded flush.
The unstamped SDK duplicate is dropped, so it cannot bypass consent epochs.
A fixed local panic notice replaces the default payload-printing hook. The
local crash file contains only the sanitized crate-relative file:line (or
unknown) and UTC time, never PanicHookInfo or its payload.

## Correlation

Recording generation maps to one random dictation_id. Starts from hotkeys,
pointer or tray share this implementation. Completion snapshots the generation
before awaiting work; island and recovery producers pass their generation.
Recovery retries inherit the original UUID without removing the original
mapping. Outstanding completion work, kept clips and retry aliases pin their
mappings independently of the five-entry support ring; ownership releases the
pins when that work ends. Recovery resolutions use the trace snapshot saved
with the kept clip. Cancellation/discard/expiry claims one terminal resolution
per attempt and never emits `retry_failed`. The ring and pins never persist.

A completion describes the original take. Recovery may still be pending:
recovery_resolution=none in that completion is expected. Join the subsequent
recovery_resolved event on dictation_id for the final disposition.

## Event catalogue

Base fields: app_version, release_channel, os, arch, disabled person-profile
and GeoIP flags. The internal consent epoch is removed before egress.
Events belonging to a take include dictation_id when a trace exists.

| Name | Properties | When | Why |
|---|---|---|---|
| app_started | version, os_version (numeric components or unknown), cpu_class (small/medium/large/unknown), engine_ready, pill_mode | Once after native setup and recognition availability snapshot | Version/device/readiness cohorts |
| app_updated | from, to (validated app versions) | Startup detects a changed stored version | Compare upgrade behavior |
| onboarding.completed | Base fields | Completion durably saved | Activation |
| recording.started | dictation_id | Capture starts | Dictation funnel |
| recording.stopped | duration_bucket, dictation_id | Capture stops | Funnel/drop-off |
| transcription.stage_finished | stage, outcome, duration_bucket, engine?, dictation_id | Decode/formatting/delivery terminates | Identify the failing stage |
| polish.finished | outcome, attempted, preset, provider, model, dictation_id | Polish terminates | Formatting adoption/fallback |
| dictation_completed | outcome, engine, model, transport, live_preview, recording_ms, first-audio and stop-to-text latency, optional text-to-landing / landing-to-posted / stop-to-posted latency, delivery_outcome, post-roll booleans, words_bucket, polish, paste, app_category; start_source, mode, start_card_shown, island_start_details, language, polish_skip_used, polish_guard_reason, polish_keep_words, polish_style, recovery_kind, recovery_resolution, focus_safe; take_result, failure_reason, os_error, paste_block, engine_reload, engine_fallback, disk_free, memory_pressure, preview_stream_failed, kept_storage_failed; per-stage ms (capture_stop_ms, prepare_ms, engine_wait_ms, engine_load_ms, inference_ms, engine_ms, formatting_ms, polish_ms, release_to_delivery_ms, insertion_ms); dictation_id | Exactly once for a stopped/cancelled desktop take, including early failures | End-to-end outcome, latency and why |
| dictation_blocked | kind, dictation_id? | Native start/delivery blocker presented | Know why the user could not proceed |
| island_action | action, source (island/tray), dictation_id? | An island action is attempted or a shared tray action succeeds | Actions taken to recover or dictate |
| island_state | state, dictation_id? | Note, notice, too-short, Escape hint or recovery is presented | Understand new visible states without content |
| recovery_resolved | kind, resolution, alt_engine_kind, latency_ms, dictation_id | Retry completes, transcribe-anyway succeeds, discard or expiry | Recovery effectiveness |
| quick_setting_changed | setting (polish/engine/mic/language/mode/live_preview), source (island/tray/app) | Successful choice/save | Discover where configuration changes happen |
| island_peek_opened | count, utc_day (numeric UTC epoch day) | Aggregated by UTC day, flushed on next entry in a new day or session shutdown | Discoverability with bounded volume |
| insights_viewed | period (week/month/all) | Insights mounts or period changes | Insights use |
| share_card_action | action (copy/save/post_x) | Share action requested | Sharing intent, including failed/cancelled actions |
| settings_opened | pane, source | Settings pane opens/changes; native navigation carries its source | Settings discovery |
| pill_native_error | code (panel_conversion/positioning/show/hit_testing), dictation_id? | Native operation fails; capped at 3/code/session | Native overlay reliability |
| $exception | code, fixed AppError/panic value, fingerprint/level, sanitized stack, provider?, provider_code?, dictation_id? | Coded failure/panic, max 3/code/session | Error Tracking issue diagnosis |

Use `take_result` for terminal analysis. The older `outcome` describes the
pipeline, not whether text appeared. A consented take must still be in its
original consent epoch at completion. No completion can be guaranteed after
a process crash, before the recorder is acquired, or after revocation. Count
unmatched starts separately; they are not evidence of lost or delivered text.

Failure vocabularies (closed; an out-of-vocabulary value drops the event):

- `take_result`: paste_posted, direct_write, delivered_confirmed, incomplete, copied,
  deferred_to_clipboard, held, history_only, kept_for_retry, no_speech,
  cancelled, lost, command, unknown. Each completion has one result.
  - `unknown` — an operation was in flight when its observer stopped, or a
    paste attempt ended without saying whether the shortcut posted. Neither a
    committed write nor a loss is known. Older events may lack the field.
  - `paste_posted` — the paste shortcut was posted at the cursor. This is an
    observation of the action, never of a result: the app cannot see another
    window's text, so a posted shortcut is never labelled delivered.
  - `direct_write` — the direct field-write API returned success, without a
    shortcut. Like `paste_posted`, visible output is unverified.
  - `delivered_confirmed` — visible text at the intended cursor, read back by a
    controlled harness (a document this repo opens and types into). Production
    never sets it.
  - `deferred_to_clipboard` — auto-paste was blocked (menu open, secure input,
    UI timeout, no accessibility): the text is on the clipboard, not at the
    cursor.
  - `incomplete` — text was ready, but delivery did not start or the attempt
    failed and History had not confirmed a save.
  - `held` — the text waits on a Paste here card.
  - `history_only` — the text reached History but not the cursor.
  - `kept_for_retry` — no text, and the capture is kept and retryable.
  - `lost` — no recoverable result was recorded, including failed insertion
    followed by failed History persistence. Missing or too-short audio is
    not evidence of silence; inspect `failure_reason` and recovery status.
  - `copied` — auto-paste is off by the user's choice and the text was copied.
  - `command`, `no_speech`, `cancelled` — the take was a voice command, heard
    nothing, or was cancelled by the user.

  Wrong-target delivery (text landing in the wrong field or app) and meaning
  change (the text differing from what was said) are **not** observable from
  telemetry. Both are proven only by controlled tests, never by monitoring what
  another app contains.
- `failure_reason`: none, recorder_unfinalized, recorder_integrity, no_audio,
  config_unavailable, engine_not_ready, cloud_key_missing, remote_offline,
  prepare_failed, too_short, engine_load_failed, engine_timeout, engine_failed,
  sidecar_died, model_unavailable, cloud_auth, cloud_transport,
  cloud_storage_limit, remote_auth, remote_timeout, remote_connect, remote_http,
  remote_response, remote_internal, not_delivered, paste_failed, copy_failed,
  no_speech_gate, silent_input, no_speech_engine. The first reason recorded for
  a take is its root cause; later ones are consequences and never overwrite it.
- `os_error`: none, no_space, quota, read_only, permission_denied, not_found,
  timed_out, other. Classified from the numeric `(os error N)` on a recorder
  error with this platform's own errno table; the message text is never sent.
- `paste_block`: none, secure_input, no_app, ui_dispatch_failed, ui_timeout,
  menu_tracking, no_run_loop_mode, active_without_key_window, accessibility_off.
- `engine_reload`: none, waited_on_warm, paid_by_take (the Parakeet warm-wait
  and inference timing heuristic from voicetypr#401, not a hardware probe).
- `engine_fallback`: none, model, gpu_to_cpu, ws_to_rest.
- `disk_free`: unknown, lt_256mb, 256mb_1gb, 1_5gb, 5_20gb, gte_20gb, sampled
  at take start on the capture volume.
- `memory_pressure`: unknown, normal, elevated, high, critical, from available
  physical memory (>=20 %, 10-19 %, 5-9 %, <5 %), sampled at take start.
- `preview_stream_failed`, `kept_storage_failed`: booleans on the take.

Stage times are capped at 600000 ms. Missing means not run or not observed;
never fill with zero. `inference_ms` is the local decode or remote/provider
round trip, not server-only compute. A streaming final can skip the batch
call. `engine_ms` includes the overall decode, not just inference.
`release_to_delivery_ms` ends when the paste, direct write, copy or clipboard
deferral returns. It includes insertion, unlike `stop_to_text_ms` (stop to
text ready). Neither proves visibility. Failed attempts can have `insertion_ms`
without a delivery time. Exclude takes without text from stop-to-text analysis:
the legacy field falls back to elapsed time at completion.

Completion vocabularies: start_source=hotkey/pointer/tray/cli; mode=hold/toggle;
details=always/changed/never; words buckets=0/1_5/6_20/21_60/61_200/gt_200;
guard=meta_reply/answered/none; style=off/clean/writing/notes/message/code.
Polish skip_used measures the existing conservative zero-wait skip decision.
start_to_first_audio_ms is absent when the recorder has no first-audio measurement.

Blocked kinds and actions match src/types/island-events.ts.
Recovery kinds: unknown, cloud_failed, network_offline, model_missing, remote_offline,
no_speech, integrity, mic_dropped_empty, engine_timed_out, engine_failed,
key_rejected, incomplete, none.
Resolutions: retried_ok, retried_failed, transcribed_anyway, discarded, expired.
Island states are the fixed native note/notice vocabulary, recording_too_short,
escape_hint and recovery. No per-frame, pointer-motion or hover analytics.
The only peek IPC is on entry; it increments a counter rather than capturing
one PostHog event for each entry.

## Coded exceptions

panic, frontend_error, pill_panel_conversion, pill_positioning, pill_show,
pill_hit_testing, retry_failed, kept_storage_failed, island_action_failed,
model_load_failed, cloud_stt_failed, polish_provider_failed, audio_device_failed,
transcription_failed, paste_failed.

Provider context uses known provider IDs or unknown. Provider codes:
timeout, rate_limited, network, unauthorized, unavailable, cancelled,
invalid_response, unknown. Cloud/remote terminal classes additionally include auth, transport, cloud_storage_limit,
model_unavailable, engine_failed and the closed remote failure categories. Unknown classes
become unknown. Provider message bodies are never an argument to the helper.
Model-load failures carry the most recent generation when available.

## Finding a VT report

1. Find the VT-XXXXX message in Discord.
2. Read its Diagnostics block: version, OS, architecture, anonymous install ID
   (only when sharing is active), last five dictation UUIDs, engine short name and
   pill mode. The block validates every field and includes no text or paths.
3. In PostHog Events, filter distinct_id by the anonymous install UUID, or
   filter dictation_id by a reported UUID. Match the report's version and time.
4. Open Error Tracking and filter code/version or follow the related exception
   events. Join recovery_resolved to the same dictation_id.

The VT report ID itself is not an analytics event or person ID. The block is
the lookup bridge. If consent is off there is no install ID and no remote event
history for that period. Trace IDs alone cannot manufacture absent events.
Existing user-written report messages and explicitly submitted attachments
remain separate from the content-free Diagnostics block.

## Insights to create in PostHog

| Insight | Definition |
|---|---|
| Dictation funnel | recording.started → recording.stopped → dictation_completed, matched by dictation_id; break down by take_result and report unmatched starts separately |
| Stop-to-text | p50/p95 stop_to_text_ms for paste_posted, direct_write and copied, split by take_result, engine and app_version |
| Stop-to-posted | p50/p95 stop_to_posted_ms plus text_to_landing_ms and landing_to_posted_ms medians, delivery_outcome=pasted; engine, transport and app_category breakdown |
| Delivery outcomes | completion count/share by delivery_outcome; app_category breakdown |
| Failure rate | failed completions / all completions; join typed error/recovery kind by dictation_id |
| Blocked rate | dictation_blocked by kind / (starts + blocked attempts); treat delivery blockers separately from start blockers |
| Recovery resolution | recovery_resolved count/share by kind and resolution; alternative engine breakdown |
| Guard fallback | completions with polish_guard_reason != none / Polish attempts; engine/version breakdown |
| Quick-setting source | quick_setting_changed count/share by setting and source |
| Errors by code | Error Tracking issues/frequency grouped by fixed fingerprint/code, version and OS |
| Stall rate | dictation_completed where any of engine_wait_ms, engine_load_ms, inference_ms, prepare_ms, formatting_ms, polish_ms or insertion_ms > 1000, over all completions; breakdown by app_version, os, engine and model. Answers "how often is a take slow", not "why". |
| Reload-paid rate | take_result any, engine_reload=paid_by_take over completions; breakdown by app_version, os, engine, model. A take that waited on a warm is `waited_on_warm` and is not counted, so the two causes stay apart. |
| Loss rate | take_result=lost over (lost + paste_posted + direct_write + copied + deferred_to_clipboard + history_only + held + kept_for_retry); split by failure_reason, os_error, disk_free and app_version. Report incomplete and unknown separately. |
| Deferral rate | take_result=deferred_to_clipboard over (paste_posted + deferred_to_clipboard + copied + held); breakdown by paste_block and app_version. A deferred take is not a lost one: the text is on the clipboard. |
| Keep rate | kept_for_retry over (kept_for_retry + lost), by failure_reason and recovery_kind. Complements recovery_resolved, which reports what happened next. |
| Full-disk losses | take_result=lost AND os_error=no_space, with disk_free at take start; a take that starts under lt_256mb is the leading indicator, so plot the two together. |
| Stage split | p50/p95 of capture_stop_ms, prepare_ms, engine_wait_ms, engine_load_ms, inference_ms, formatting_ms, polish_ms, release_to_delivery_ms and insertion_ms for paste_posted takes; engine and app_version breakdown. Shows which stage owns a regression. |
| Release-to-delivery | p50/p95 of release_to_delivery_ms and of the per-take difference from stop_to_text_ms where both exist, split by take_result. The gap includes queueing and insertion; compare insertion_ms. |
| Stage p50/p95 by platform | p50/p95 for each present stage, with sample count, by os × arch (macOS aarch64, macOS x86_64, Windows x86_64), engine, model and take_result. |
| First successful dictation | Production proxy per anonymous installation: first paste_posted, direct_write or intentionally copied take after onboarding.completed. Report elapsed time from first app_started and share of onboarded installations reaching that action within 24 h, split by result. Never count deferred, held, incomplete or unknown as success. Visible delivery requires a controlled readback test; do not infer it from this proxy. |
| Outcome mix | take_result share over all completions, by app_version and os, so deferred, lost and incomplete are never folded into one "failed" number. |

## Validation and runtime gates

Unit contracts cover serialized event schemas, exception/panic scrubbing,
dedupe, legacy migration/deletion, generation correlation and report blocks.
Frontend gates: typecheck, oxlint, Vitest, production build. Rust format is a
separate gate; Claude must compile, cargo test and clippy this patch.

NEEDS-SMOKE: release ingestion on PostHog EU; Error Tracking issue grouping and
in-process symbols; coded panic delivery/location without payload text;
consent off/on while events are queued; cold startup/update; real-speech
dictation trace continuity across success/block/failure/retry/expiry; native
panel focus/back-to-back dictation on macOS and Windows; failed native
position/show/hit-test operations; one-day/session peek flush; actual Discord
report lookup. Debug builds cannot prove release ingestion.
