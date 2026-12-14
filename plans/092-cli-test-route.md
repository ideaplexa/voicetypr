# Plan 092 — CLI test route: the real dictation pipeline from a file

Status: BUILT on b9/cli-test-route (VOIC-51, MOI-1688). Queues behind the 2.1.0
cut (VOIC-6). Advances master plan 2.5 (CLI parity) and 1.3 (harness through
the CLI).

## Why

Release checks drove the GUI on the founder's Mac: the hands-on rows switched
his microphone, stole focus and still missed MOI-1686's 15 s stall (founder,
11 Dec: "if we make our app CLI fast or CLI native, then you don't need to
bother with the using fucking app for testing every fucking time").

## What

`voicetypr dictate take --file <clip> [--file ...] [--engine E --model M]
[--cancel-after-ms N] [--tail-ms N] --json` asks the running app (installed or
a test build) to run one take: the CLI decodes the file and sends 48 kHz mono
samples on the reply connection; the app plays them, 10 ms at a time at real
time, into the recorder's own callback in place of an input device, then stops
the take with the user-stop path. Everything from "audio captured" on is the
hotkey's code: post-roll and drain, speech gate, normalise and resample, engine
route and warm processes, live preview, vocabulary, formatting, Polish, guards,
the dictation queue. The text and every stage's timing come back as one JSON
line instead of a paste.

A headless take is a recording generation marked in `recording/headless.rs`.
The desk-side effects check that mark at their single owner: the pill and its
notices (`outcome::present`), sounds, media pause, focused-app capture, voice
command keys, paste and clipboard (`deliver_dictation`), History, saved and kept
recordings, analytics. Gated by `allow_cli_dictation` (default off), like
`dictate start`.

`scripts/rc-check/` runs rows on top: single take per local engine, three back
to back, cancel mid-take, a take over 60 s, a take after N idle minutes, and a
soak (a take every 1–15 random minutes for an hour). Bounds are a config file
(`bounds.json`, `bounds.ci.json`); a take fails on a broken bound, a WER over
the limit or the wrong ending. Public LibriSpeech test-clean clips only, pinned
by hash; output carries counts and timings, never text.

CI (`native-ci.yml`, macOS and Windows): a debug build under
`com.ideaplexa.voicetypr.rccheck` with the trial stub runs the back-to-back and
over-60 s rows on Whisper base.en, and fails on a History row or a changed
clipboard.

## Stays GUI-only

The OS key hook and hold-to-talk timing, focus and paste into another app, the
pill window, permission prompts, the updater, a real microphone and its device
changes.
