# CI and releases

## CI

- `ci.yml` runs change classification and workflow lint in parallel. Frontend
  starts after classification. Native CI starts after classification and
  workflow validation, alongside frontend. Draft PRs skip native CI.
- `native-ci.yml` runs six independent release-lane jobs on GitHub-hosted
  runners (`macos-15` and `windows-2022`). macOS has a workspace test and
  Clippy job (`macos-checks`), a parallel headless RC regression job
  (`macos-rc`, enabled by the same `run_macos_checks` input), and a release
  build and packaging job (`macos-bundle`). Windows has a workspace test and
  Clippy job (`windows-checks`), a release build and packaging job
  (`windows-bundle`), and the Haswell SDE transcription smoke
  (`windows-haswell-sde`). The two Ubuntu gates `build-macos` and
  `build-windows` require every job on their platform to succeed; `build-macos`
  requires both `macos-checks` and `macos-rc` when macOS checks are enabled.
  A missing runner skips its gate so the original failure remains visible to
  runner-capacity. Labelled return and stop-stage probes download the Windows
  preview after the Windows gate passes.
- The macOS Whisper fixture and Windows ORT fixture reuse the same job's
  Cargo-reported workspace test binaries. `macos-checks` compiles the test
  harnesses once with `cargo test --no-run`, then executes them, and writes the
  compilation/execution timing split to the job summary without changing the
  JSON compiler-artifact receipt. `macos-rc` owns the RC model/clip cache and
  the headless check and fault rows, including the full elapsed-time recovery
  retry. Windows runs unit and integration executables through `run-tests.ps1`,
  which embeds the Common Controls manifest in temporary copies. The separate
  `windows-check.yml` workflow remains available for faster Windows feedback.
- Runner capacity: GitHub cancels a hosted job it cannot give a runner within
  about 15 minutes ("not acquired by Runner", no steps). After every run whose
  native jobs were due, CI's `runner-capacity` job names each failed job in the
  run summary as runner capacity or a real failure. It does not go by the
  native job's result: with one native job cancelled unacquired and another
  passed, GitHub reports that result as neither failure nor cancelled. Its step
  never fails the run. If every failure was runner capacity on a same-repository
  run (fork PRs have read-only tokens and are re-run manually by a maintainer),
  it dispatches `ci-runner-retry.yml`, which waits for the run to finish and
  either dispatches one fresh `ci.yml` fallback run on `depot-macos-26` (when a
  main GitHub `macos-15` lane starved and the branch tip still matches; fallback
  runs never auto-retry a second time) or re-runs the failed jobs in place once
  (for non-macOS misses, scoped `rust-speech-cpu-macos` PR lanes, or un-rebased
  PR branches). A second miss is left for a person. GitHub dispatches only
  workflows the default branch has, so `ci-runner-retry.yml` must also exist on
  `main`; the dispatched run uses the copy on the run's branch.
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
  - Every dispatch, including `dry_run`, requires one completed successful
    `ci.yml` run with successful jobs `changes`, `workflow`, `frontend`,
    `native / build-macos`, and `native / build-windows`. The gate first looks
    for that run on the exact dispatched commit, ignoring pull-request runs.
    If none exists, it also accepts a successful push or manual-dispatch CI run
    on a different commit whose root tree exactly matches the dispatched
    commit's tree (the gate reads the run commit back and compares the tree
    again). A workflow success with skipped application or native jobs is not
    enough. The gate uses the default `GITHUB_TOKEN` with `actions: read` and
    `contents: read`; there is no override. `native-ci.yml` supplies the two
    native gates; `windows-check.yml` is optional and does not replace the
    full Windows installer lane. CI runs on pushes to main, `hotfix/**` and
    `release/**` and on pull requests into them; dispatch CI manually for any
    other branch and wait for all required jobs to succeed before dispatching
    release. If the tree changes, rerun CI; a new commit with the same tree
    can use the matching-tree fallback, while exact-SHA CI remains the direct path.
  - Stable pushes the version bump and tag to the dispatched branch (`main` or
    `hotfix/*`); beta pushes only the tag, leaving the branch unchanged.
  - The release is created as a **draft**; publishing is a separate,
    founder-approved step (`gh release edit <tag> --draft=false`).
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
    `macos-15` (Apple Silicon cross-compiling `x86_64-apple-darwin`) and keeps
    `macos-15-intel` as the one-click native fallback. The cross lane rejects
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
