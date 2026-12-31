<div align="center">
  <img src="src-tauri/icons/icon.png" alt="Voicetypr app icon" width="128" height="128">

  # Voicetypr

  **Offline-first voice-to-text dictation for macOS and Windows.**

  Speak in any app. Voicetypr transcribes your voice and places the result at your cursor.

  [![Latest release](https://img.shields.io/github/v/release/ideaplexa/voicetypr?display_name=tag)](https://github.com/ideaplexa/voicetypr/releases/latest)
  [![License: AGPL-3.0](https://img.shields.io/badge/license-AGPL--3.0-2563eb.svg)](LICENSE)
  [![macOS 14+](https://img.shields.io/badge/macOS-14%2B-111827)](https://voicetypr.com/download)
  [![Windows 10/11](https://img.shields.io/badge/Windows-10%2F11-0078D6)](https://voicetypr.com/download)
  [![Downloads](https://img.shields.io/github/downloads/ideaplexa/voicetypr/total)](https://github.com/ideaplexa/voicetypr/releases)

  [Website](https://voicetypr.com) · [Download](https://voicetypr.com/download) · [Changelog](https://voicetypr.com/changelog) · [Help](https://voicetypr.com/help)
</div>

## Overview

Voicetypr is an open-source desktop dictation app built with Tauri, Rust, and React. Use a global hotkey to record, transcribe locally or through an optional cloud provider, format the result, and insert it into the app you are already using.

Local transcription is the default. After the trial, a lifetime license keeps local models unmetered: no subscription, per-minute API fee, or cloud usage quota. Optional cloud modes still use the selected provider's billing and limits.

## Features

- **Dictate anywhere:** a global hotkey, push-to-talk, toggle recording, back-to-back dictation, and automatic insertion at the active cursor.
- **Live preview and voice edits:** watch recognition in a non-focus-stealing recording pill, correct text inline while speaking with commands such as “scratch that” or “delete last sentence,” and use Undo or History recovery for words removed by voice edits.
- **Command Mode:** a dedicated hotkey attaches a spoken command to the recording with the relevant selection and target context, then runs it through the configured Polish provider.
- **Local transcription:** on Apple Silicon macOS, Parakeet (including Ultra, V3, and V2), Cohere Transcribe 2 Nano (8-bit) with live preview and chunking for takes up to 30 minutes, Cohere Transcribe 2.0 (8-bit), and Whisper; on Windows x64 CPUs that meet its runtime requirements, Parakeet Ultra and V3 on CPU with the bundled ONNX Runtime (no separate VC++ or Vulkan runtime installers) plus Whisper on CPU or in the optional isolated Vulkan GPU sidecar.
- **Optional cloud speech-to-text (BYOK):** Soniox (realtime), Deepgram (streaming), AssemblyAI 3.7 (streaming and REST), OpenAI (including opt-in Realtime), Google Gemini (including opt-in Gemini Live and optional Gemini native cleanup for uploads), Meta Muse, Groq, and Cohere.
- **AI Polish and formatting:** OpenAI, Anthropic, Google Gemini, OpenRouter, or custom OpenAI-compatible endpoints whose configuration and credentials save atomically and remain bound to their endpoint/model generation; built-in Voicetypr cleanup; experimental Labs Local Polish; and compatible installed coding CLIs (Claude Code, Codex, pi, oh-my-pi, OpenCode 2.x, fx, and Antigravity).
- **File transcription:** transcribe audio and video files, with speaker diarization available through supported Deepgram, Soniox, and AssemblyAI modes.
- **Transcript history:** search, filter, inspect metadata, compare original and formatted text, copy, save, or re-transcribe.
- **Network Sharing:** use another Voicetypr installation as a private transcription server over TLS with a pinned SHA-256 certificate fingerprint.
- **Agent-ready CLI and MCP:** give scripts and local AI agents transcription, microphone capture, dictation control, provider/settings introspection, and a stdio MCP server.
- **Release channels:** choose Stable or Beta updates. Microsoft Store installations remain Store-managed.
- **Native performance:** a small React interface backed by Rust audio, transcription, hotkey, and insertion pipelines.

## Command-line interface

Voicetypr's CLI gives scripts and AI agents access to transcription and dictation: audio in, plain text or structured JSON out. With a lifetime license and a local model, there are no per-minute API fees or cloud usage quotas.

Install the `voicetypr` command from **Settings → Advanced**, then use it from an agent or terminal:

```bash
voicetypr --help
voicetypr status --json
voicetypr providers --json
voicetypr models --json
voicetypr settings --json
voicetypr transcribe --file note.wav --json
voicetypr record --until-silence --json
voicetypr dictate toggle
```

Human-readable output is the default. Add `--json` for structured automation output. With a local engine, audio stays on the machine; selecting a cloud provider or a remote Voicetypr server sends audio to that configured service.

`voicetypr dictate start|stop|toggle` presses the dictation shortcut in the running app instead, under the same license rules, so the take uses the app's selected engine and Polish settings, cloud ones included. It is off until you turn on **Start from the command line** under Recording; until then it exits 1 and says so. It never opens Voicetypr itself and exits 0 when something changed, 1 when nothing did (the line says why), 3 when Voicetypr is not running and 4 when it did not answer.

### MCP server

`voicetypr mcp` runs a stdio Model Context Protocol server for MCP-capable agents. It exposes:

- `voicetypr_status`
- `voicetypr_dictate`
- `voicetypr_transcribe_file`
- `voicetypr_project_vocabulary`
- `voicetypr_speak`
- `voicetypr_polish`

### Local agents for AI formatting

The Polish provider picker also supports installed, signed-in coding CLIs.
Each formatting request uses a fresh process in an empty temporary directory
(Claude Code can prepare that single-use process ahead of time);
the CLI still sends the transcript to its model provider.

Claude Code defaults to Sonnet with Low effort. Codex defaults to GPT-6 Luna,
Medium effort and Fast mode; pi and oh-my-pi use their CLI's default model
with thinking Off. Saved model and reasoning choices remain unchanged.
Claude Code disables slash commands with
`--disable-slash-commands` when the installed CLI supports it.

OpenCode 2.x runs through a dedicated standalone ACP process with tool
execution, MCP servers, and plugins disabled for the formatting request.

## Privacy and data flow

Voicetypr is offline-first, but the selected mode determines what leaves your computer:

| Mode | Data flow |
| --- | --- |
| Local transcription | Recorded audio and transcription stay on the device. Model files are downloaded once and stored locally. |
| Cloud transcription | Recorded audio is sent to the cloud speech-to-text provider you selected. |
| AI formatting | The transcript is sent to the AI provider or coding-agent account you configured; on-device cleanup stays local. |
| Network Sharing | Audio is sent over TLS to the Voicetypr server you explicitly configured and pinned by SHA-256 certificate fingerprint; legacy unencrypted connections require explicit consent. |

Diagnostics and product-analytics controls are available in Settings. See the [Privacy Policy](https://voicetypr.com/privacy) for the current collection and retention details.

## Installation

**Supported desktop platforms:** macOS 14+ (Apple Silicon primary; Intel legacy/best-effort) and 64-bit Windows 10/11. Linux desktop is not currently planned; future Linux, server, and embeddable use cases will be approached CLI-first/SDK + cloud rather than by maintaining a third desktop shell.

### macOS

Requirements: macOS 14 or later, Apple Silicon (fully supported) or Intel (legacy/best-effort), microphone permission, and Accessibility permission for cursor insertion.

1. Download the latest macOS package from [voicetypr.com/download](https://voicetypr.com/download) or [GitHub Releases](https://github.com/ideaplexa/voicetypr/releases/latest).
2. Open the DMG and move Voicetypr to Applications.
3. Launch the app, grant the requested permissions, and download a transcription model.

Apple Silicon is the primary macOS target and supports Whisper, Parakeet, and Cohere local transcription.
Intel packages remain available as a legacy Whisper-only download while the
project evaluates usage before a separately announced end-of-life.

Release builds are signed and notarized by Apple.

### Windows

Requirements: 64-bit Windows 10 build 19041 or later, or Windows 11.

Choose either distribution:

- [Direct installer](https://voicetypr.com/download) — updated through Voicetypr's Stable or Beta channel.
- [Microsoft Store](https://apps.microsoft.com/detail/9p8j3x9b2jg6) — updated through the Store.

Windows can use the bundled CPU transcription path on every supported machine. Optional Vulkan acceleration runs in an isolated sidecar process and falls back to CPU if the GPU path is unavailable.

## Quick start

1. Open Voicetypr and choose a local or cloud transcription model.
2. Set the primary recording shortcut in General settings.
3. Place the cursor in any text field.
4. Press the shortcut, speak, and stop recording.
5. Voicetypr inserts the transcript at the cursor and stores it in local history.

## Architecture

| Layer | Technology and responsibility |
| --- | --- |
| Desktop shell | Tauri v2 windowing, menus, updater integration, permissions, and packaging |
| Frontend | React 19, TypeScript, Tailwind CSS, Base UI, and Zustand |
| Backend | Rust recording, resampling, transcription orchestration, hotkeys, history, and cursor insertion |
| Local engines | Whisper on macOS and Windows; the Parakeet/Cohere Swift sidecar on Apple Silicon; Parakeet Ultra and V3 on supported Windows x64 CPUs |
| Windows GPU isolation | Optional Vulkan Whisper sidecar; the main executable remains CPU-safe |
| Network Sharing | Remote transcription over TLS with a pinned SHA-256 certificate fingerprint. A password is optional for transcription and required for model control. Legacy unencrypted connections require explicit consent. |

## Build from source

Prerequisites:

- Node.js and pnpm
- Rust stable toolchain
- Tauri v2 platform prerequisites for your operating system
- Xcode command-line tools on macOS or Visual Studio Build Tools on Windows

```bash
git clone https://github.com/ideaplexa/voicetypr.git
cd voicetypr
pnpm install
pnpm tauri:dev
```

Useful checks:

```bash
pnpm lint
pnpm typecheck
pnpm test:frontend
pnpm test:backend
pnpm check
```

See [`AGENTS.md`](AGENTS.md) and [`CLAUDE.md`](CLAUDE.md) for repository conventions and architecture notes.

## Contributing and support

- Report reproducible bugs through [GitHub Issues](https://github.com/ideaplexa/voicetypr/issues).
- Use the in-app **Report a problem** page when logs and system configuration would help diagnosis.
- Review existing issues and pull requests before starting overlapping work.
- Keep platform-specific behavior explicit and preserve the CPU-safe main-process invariant on Windows.

## License

Voicetypr source code is licensed under the [GNU Affero General Public License v3.0](LICENSE).
