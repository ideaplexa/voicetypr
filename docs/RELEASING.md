# CI and releases

## CI

- `ci.yml` runs change classification and workflow lint in parallel. Frontend
  starts after classification. Native CI starts after classification and
  workflow validation, alongside frontend. Draft PRs skip native CI.
- PRs, pushes, schedules and automatic retries use GitHub-hosted runners only,
  including the Rust speech and labelled Windows probes. For an explicit
  release check, dispatch `ci.yml` in `ideaplexa/voicetypr` with
  `use_depot_macos=true` to select `depot-macos-26` for the ARM Mac lanes.
  This defaults off and cannot be selected by a PR, including a fork PR.
  The manual Intel CI lane stays on `macos-15-intel`.
- `native-ci.yml` runs checks, parallel headless RC regressions and bundles on
  `macos-15` and `windows-2022`, plus Haswell SDE on Windows. The Ubuntu
  `build-macos` and `build-windows` gates require all enabled lanes on their
  platform to succeed. Labelled probes download the gated Windows preview.
- PRs compare from the merge base and scope native checks by platform.
  Pushes compare the previous tip to the new SHA. Frontend-only pushes skip
  native CI. Native changes on `main` keep the full suite to save Rust caches
  and record non-PR release evidence. Nightly and manual CI also run in full.
  Allowlisted docs-only pushes to `main` or `hotfix/*` run frontend checks
  so a release can use their result.
- The macOS Whisper fixture and Windows ORT fixture reuse the same job's
  Cargo-reported workspace test binaries. `macos-checks` compiles the test
  harnesses once with `cargo test --no-run`, then executes them, and writes the
  compilation/execution timing split to the job summary without changing the
  JSON compiler-artifact receipt. `macos-rc` owns the RC model/clip cache and
  the headless check and fault rows, including the full elapsed-time recovery
  retry. Windows runs unit and integration executables through `run-tests.ps1`,
  which embeds the Common Controls manifest in temporary copies. The separate
  `windows-check.yml` workflow remains available for faster Windows feedback.
- If every failure is a hosted job that never acquired a runner (no steps,
  no runner and a GitHub capacity annotation), `runner-capacity` requests
  `ci-runner-retry.yml` on the default branch. It rechecks the completed run
  and retries only failed jobs in place once. Superseded runs, real failures,
  paid runs and second misses get no automatic retry. Fork PR tokens are
  read-only, so a maintainer must retry those manually.
- Rust caches are saved on `main`, `release/**` and `b9/batch`. PR jobs can
  restore dependencies without filling the cache with per-PR builds. To stay
  within GitHub Actions' repository cache budget, `macos-checks` and `macos-rc`
  share `macos-arm64-checks` (with `macos-checks` as the sole saver), and
  `windows-checks` and `windows-haswell-sde` share `windows-x64-tests` (with
  `windows-checks` as the sole saver). Bundle dependencies use separate caches.
  Both Vulkan consumers verify the cached executable’s checksum and recheck the
  compiler settings on hits. The bundle checks the staged binary for AVX-512.
  Haswell always uses the pinned Vulkan loader. Release builds do not consume
  the CI sidecar binary cache.
- Cache boundaries are deliberate. The Local Polish CI helper key covers the
  checked-in `sidecar/local-polish` inputs, `.github/actions/local-polish`,
  the cache schema version and the runner platform/image; unrelated
  `native-ci.yml` or `release.yml` edits do not invalidate it. Exact hits still
  reverify the cached bytes and runtime checks, while release builds always
  build fresh from the pinned, hash-verified source archive. The Nano Metal
  worker cache is scoped to `tools/cohere-speech-runtime/target` and keyed by
  that tool's manifests, lockfile, build script and source trees plus the Rust
  and Xcode/Swift toolchains and `aarch64-apple-darwin`; the whisper.cpp
  upstream is not cached and is materialized and hash-verified by `build.sh`
  on every run. Caching never skips the worker build command, format, Clippy,
  tests, architecture, ready-handshake or NOTICE comparisons.

## Releasing

- `release.yml` (manual dispatch): `channel` stable|beta, `release_type`
  current|patch|minor|major, `beta_number`, `dry_run`, `macos_intel_runner`,
  `notes` (optional updater highlights).
  - Every dispatch, including a dry run, first looks for a successful non-PR
    `ci.yml` run on the exact SHA with five completed, successful jobs —
    `changes`, `workflow`, `frontend`, `native / build-macos` and
    `native / build-windows`. A full push or manual run on another commit
    also qualifies if its root tree matches and GitHub confirms the tree.
  - Only on `main` or `hotfix/*`, the gate can instead pair a successful
    exact-SHA run passing the first three jobs with the nearest full pass
    among the previous 25 first-parent commits. Both runs must be non-PR
    runs on that branch. The entire Git diff must contain only regular,
    non-executable additions or edits to UI TypeScript/CSS or locale JSON in
    `src/`, Markdown in `docs/`, images in `src/`, `public/` or `docs/`,
    or root `README.md` and `CHANGELOG.md`. Rust-embedded files, build inputs,
    workflow changes, renames, deletions, unknown paths and shallow or missing
    history disqualify reuse. See `isReleaseFrontendPath` for the exact list.
  - If evidence is insufficient, dispatch full CI on the exact commit and
    wait for it to pass. There is no override. All release builds still use
    the dispatched SHA, with fresh installers and unchanged signing and
    notarization steps. The manual release workflow uses Depot for Mac and
    Windows builds by default.
  - Stable pushes the version bump and tag to the dispatched branch (`main` or
    `hotfix/*`); beta pushes only the tag, leaving the branch unchanged.
  - The release is created as a **draft** so assets and `latest.json` notes can
    be verified first; once verified, publish it directly
    (`gh release edit <tag> --draft=false`).
  - The job fails if the dispatched branch moves during the build — don't push
    to that branch while a release runs.
  - `CHANGELOG.md` is edited by hand before releasing.
  - **Updater highlights are not the release body.** `latest.json` → `notes`
    must contain a short, plain summary (3–5 Markdown bullets), never the full
    release body, headings, images or a commit list. Full notes live only on
    the website changelog (`voicetypr.com/changelog#v<version>`, which the app
    links to) and the GitHub release page. Example:
    ```text
    - More reliable back-to-back dictation.
    - Clearer update controls and release highlights.
    - Fixes for microphone recovery.
    ```
  - `Generate latest.json` populates `notes` automatically via
    `.github/scripts/release-tool.mjs generate-notes` in priority order:
    1. Explicit `notes` workflow_dispatch input (if non-empty).
    2. For **stable**: up to 5 top-level highlights from that version's section
       in `CHANGELOG.md`.
    3. For **beta**: up to 5 cleaned `feat`/`fix`/`perf` commit subjects since
       the previous release tag (skipping `ci`/`docs`/`chore`/`test`/`refactor`
       and internal dev/test scopes).
    4. Fallback placeholder `See the release notes for vX` if none match.
    If you still want to polish wording on the draft before publishing, replace
    `.notes` in `latest.json` and re-upload it before publishing so the rolling
    beta channel copies the same summary.
    A placeholder, missing notes or an offline request gets a friendly generic
    overview in What's new, always with a link to the installed release.
    The tagged manifest download is capped at **64 KiB**, including responses
    without a trustworthy Content-Length; oversized or malformed responses use
    that same fallback. Keep the complete JSON asset within this limit.
  - What's new reads `notes` from the **installed version's tagged**
    `releases/download/v<version>/latest.json`, never a rolling channel or the
    GitHub release body. The workflow stages the full generated/existing body
    in a separate `release-body` artifact for `body_path`; do not reconstruct
    it from manifest notes. The update confirmation shows at most five
    plain-text lines of `notes`.
  - Update confirmation actions are **Install and restart**, **Full changelog**,
    and **Cancel**.
    Cancel defers installation and keeps the update available. Its literal
    caption is required for macOS Escape: rfd 0.16.0 adds custom NSAlert buttons
    without key equivalents, and AppKit automatically binds Escape to "Cancel".
    On Windows, rfd enables TaskDialog cancellation; Escape returns `IDCANCEL`,
    mapped through tauri-plugin-dialog to the cancel caption, never install.
  - Both macOS DMGs are separately notarized, stapled and Gatekeeper-checked before upload, including in dry runs.
  - Intel macOS is a cross-compile pilot: `macos_intel_runner` defaults to
    `depot-macos-26` (Apple Silicon cross-compiling `x86_64-apple-darwin`).
    Alternatives are `macos-15` for cross-compiling and `macos-15-intel`
    for native builds. The cross lane rejects
    non-thin-`x86_64` Mach-O output, Homebrew/Cellar dynamic references,
    deployment targets other than macOS 14.0, AVX-512 code above baseline, and
    missing hardened-runtime/microphone signing before DMG notarization. A
    signed cross-built artifact still requires real-Intel execution smoke
    before the pilot is trusted; Rosetta verification is not Intel-hardware proof.
- `update-beta-channel.yml` updates the rolling `beta` prerelease manifest when
  a release is published (the public URL is CDN-cached for a few minutes).
  Updater endpoints (`commands/updater.rs`): stable
  `releases/latest/download/latest.json`; beta
  `releases/download/beta/latest.json`. Betas must be GitHub prereleases.
- `store-msix.yml` builds the Store MSIX for an exact reviewed commit on `main`
  (artifact only; submission in Partner Center is manual). Store installs are
  Microsoft-signed; the direct Windows installer is not Authenticode-signed
  yet (SmartScreen warning).

## Windows runtime (direct installer)

- Windows x64 Parakeet uses the official Microsoft ONNX Runtime 1.28.0 CPU
  DLL, staged by `scripts/stage-windows-ort.cjs` using the pinned archive/DLL
  SHA256 values in `src-tauri/models/onnxruntime/provenance.json`. NSIS and MSIX
  put `onnxruntime.dll` beside the executable with its notices. Loading is lazy
  and CPU-admitted; no static ORT or DirectML. CI checks native imports and the
  main executable's linker MAP to enforce that design.
- Windows builds use `.github/actions/ggml-cpu-baseline`; Windows artifact
  uploaders must pass `.github/actions/ivy-bridge-smoke` (Intel SDE, no AVX2)
  first. This CLI admission check is not real-speech or installed-app smoke.
- No `vc_redist.x64.exe` and no Vulkan runtime installer ship or run.
  `voicetypr.exe` is built with the static CRT, but whisper-rs OpenMP imports
  `vcomp140.dll`, so the build stages the Visual C++ runtime DLLs (CRT + OpenMP)
  from the Visual Studio redist folder:
  `pwsh scripts/stage-windows-vc-runtime.ps1 -OutDir src-tauri/windows/resources/vcredist`
  (run by `release.yml`, `native-ci.yml` and `scripts/release-windows.ps1`; it
  fails if `vcomp140.dll` or `vcruntime140.dll` is missing). The folder is
  gitignored and bundled via `tauri.windows.conf.json`.
- `src-tauri/windows/installer-hooks.nsh` copies those DLLs beside
  `voicetypr.exe` after install (app directory precedes System32 in the DLL
  search order), aborts with a clear message if `vcomp140.dll` or
  `vcruntime140.dll` is absent, and deletes them on uninstall by iterating the
  bundled folder.
- The Vulkan loader (`vulkan-1.dll`) comes from the GPU driver. Without it the
  app falls back to CPU and says Vulkan is not installed.
- `scripts/check-windows-install.ps1 -Installer <setup.exe>` runs in
  `release.yml` (before signing/staging) and `native-ci.yml`: silent install,
  `dumpbin /dependents` of `voicetypr.exe`, the sidecar and every installed DLL
  (each import must be a Windows system DLL on the script's allowlist or ship in
  the install dir; Visual C++ runtime DLLs are never allowlisted), `voicetypr.exe
  --version` exits 0, silent uninstall leaves none of the runtime DLLs. If it
  flags a genuine Windows system DLL, add it to the allowlist in the script.
  The runner has a system redist, so the dependency check is the real proof; a
  fresh VM without VC++ stays NEEDS-SMOKE (`plans/082`, B.2).
- The manual `scripts/release-windows.ps1` path runs those installer, Vulkan
  import, lazy-ORT import/MAP and Ivy Bridge checks before signing or uploading.
  It requires PowerShell 7 (`pwsh`), `dumpbin`, 7-Zip (`7z`) on PATH, network access for pinned Intel
  SDE and the speech sample, and a Windows x64 build with its linker MAP.
  `-SkipBuild` still runs the checks and requires the staged installer to match
  the current build output; the installed executable must match the checked
  executable. A failed check or asset upload stops the script with an error;
  earlier successful uploads are not rolled back.
- `sidecar/parakeet-swift/build.sh` fails if the sidecar cannot answer its
  protocol check. Vitest excludes the ignored `agent/` tooling tree.
- `windows-check.yml` only stubs the resources (`vcredist/placeholder.dll`,
  `voicetypr.pdb`, a sidecar) so clippy and tests compile; it builds no installer.

macOS native builds apply the CPU-only whisper.cpp VAD patch and the hidden
Whisper `eager_final` window feed (`src-tauri/cmake/whisper-eager-v1.*`, which
includes the VAD patch) through `.cargo/config.toml`. Preserve
`--cfg voicetypr_vad_cpu_only_v1 --cfg voicetypr_whisper_eager_v1` when
appending Rust linker flags and keep the cache epoch (`v0-rust-whisper-eager-v1`)
separate from pre-patch artifacts; the native link sentinels reject stale
archives. No ORT ships on Mac.

## Discipline

- Claim non-trivial work in `plans/README.md`; plans are `NNN-slug.md` (letter
  suffix for follow-ups). Done plans move to `plans/archive/`. Hardware checks
  go in `plans/SMOKE.md`; `NEEDS-SMOKE` means code-frozen and unverified.
- Any code change after a beta is published needs a new `X.Y.Z-beta.N+1`.
  Stable promotes the tested final beta without unrelated changes.
- Every release must be significant (founder rule): batch finished work into
  one beta instead of shipping one small fix at a time, since each release
  goes through the full build, check and publish steps.
