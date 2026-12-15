# Pinned Local Polish runtime

`source.json` pins the MIT llama.cpp runtime by full commit and the SHA-256 of
that commit's codeload archive, not model weights. The downloaded archive is
hashed before extraction; a mismatch fails closed. Refresh both pins together
after reviewing upstream changes (a changed archive is not accepted automatically).
Build on a native
arm64 Mac with Xcode/CMake or Windows x64 with VS 2022 C++/CMake:

```
node sidecar/local-polish/build.mjs
```

`LOCAL_POLISH_SCRATCH` moves source and CMake outputs off the worktree (on the
founder's Mac it must point to an owned directory on the external drive).
The build is limited to two compiler jobs and supports no Intel Mac output.

Output is `dist/local-polish-sidecar-<Tauri-target>[.exe]`. Tauri `externalBin`
installs it as `local-polish-sidecar[.exe]` beside the app executable, including
`Contents/MacOS` on macOS. For arm64 packaging, pass both
`src-tauri/tauri.macos.conf.json` and `src-tauri/tauri.macos.local-polish.conf.json`.
The normal Mac config and Intel release lane deliberately omit this runtime.
Windows packaging passes `src-tauri/tauri.windows.conf.json` followed by
`src-tauri/tauri.windows.local-polish.conf.json`. These opt-in overlays leave
development, the Store lane, and other existing packaging callers unchanged.
`contracts.mjs` runs before every build/cache reuse and checks both overlays
against root plus platform bundle lists. Tauri replaces arrays rather than
concatenating them: an omitted entry now fails before packaging. The workflow's
dependency-free Node tests also exercise new base entries and inherited arrays.

llama/ggml and the MSVC CRT are static. macOS uses only system frameworks and
libraries, with embedded Metal shaders and a macOS 14 deployment target.
Windows is x64 AVX2, not runner-native, with OpenMP, BLAS, external GPU backends,
OpenSSL and dynamic backend loading disabled. No new runtime DLLs are staged.
MSVC `/arch:AVX2` can emit BMI1/BMI2 even with the explicit ggml BMI2 kernels
disabled. The Windows runtime admission gate must therefore require AVX2,
FMA, F16C, BMI1 and BMI2 (the Haswell/Ryzen baseline), not AVX2 alone.
The server's prebuilt web UI download and subprocess tools are disabled.
`NOTICE` carries the runtime and bundled third-party notices.

`verify.mjs` verifies version, architecture, build options, imports, and the
lifecycle's argv by reaching the expected missing-model failure. On macOS, a
second probe closes stdin while the helper would otherwise block on a FIFO;
this checks the parent-lifetime watcher in the packaged binary. Windows also
checks the generated Release `/MT`/AVX2 project and rejects AVX-512 registers in
disassembly. These checks do **not** prove inference, HTTP readiness, cancellation,
or actual hardware compatibility; no model is downloaded or uploaded here.

Native CI builds an arm64 app/DMG and Windows NSIS installer. The packaged binary
and notice are checked, not just their staging paths. Job summaries record build
minutes and installer bytes. There is no same-commit no-sidecar baseline, so these
are total sizes, not an asserted installer delta. Fresh-build timing includes
download, configure, compile and verification; cache-hit summaries say so.

Only native CI caches the platform-built helper. The exact key includes both
source pins, every top-level file in this directory (including local C++ sources),
the action/workflow build inputs, and runner OS/architecture/image version.
There are no restore fallbacks. Every hit checks its recorded build identity,
target and binary SHA-256 before rerunning the runtime argv, architecture and
system-library checks. A bad hit fails the job rather than silently rebuilding.
These are corruption/compatibility checks, **not provenance**: a cache writer
can replace a binary and its metadata. Release lanes therefore never restore
this cache or use `--cached`; they always extract verified source into a clean
source/build directory and rebuild. No PR-writable helper cache is promoted to
a release artifact.

The existing macOS Developer ID bundle signing/notarization signs the nested
executable. Windows still has only the existing **Tauri updater signature** on
the installer; that is not Authenticode. No certificate, release trigger, publish
gate or model-upload step is added. Packaging does not start the helper. The
prerelease-only Labs route starts it on demand, with the flag off by default.
The first take after startup or idle keeps the deterministic text while the
helper loads; a later take can use the warm helper without spending its budget
on startup.

## Manual beta smoke setup (no download source)

Quit the signed beta before editing files. Use the private Q8 handoff from
VOIC-34/VOIC-40; verify `r3-q8.gguf`, `LICENSE`, and `MODIFIED-WEIGHTS.txt`
against its `SHA256SUMS` (`shasum -c SHA256SUMS` on macOS, `Get-FileHash
-Algorithm SHA256` on Windows). Copy only those three payload files to:

- macOS: `~/Library/Application Support/com.ideaplexa.voicetypr/local-polish/lfm25-350m-r3-q8/`
- Windows: `%LOCALAPPDATA%\com.ideaplexa.voicetypr\local-polish\lfm25-350m-r3-q8\`

Write `.verified-revision` in that directory **last**, as the ASCII text
`19e1fa90618826b2c669585e7176ed130631de23` with no newline or BOM. In the
application's existing `settings` JSON file (same app-support root on macOS;
`%APPDATA%\com.ideaplexa.voicetypr\settings` on Windows), preserve every other
key and set `"labs_local_polish_enabled": true`. Relaunch and use built-in
Clean Dictation with a trial or licence and no configured own provider. Quit
and remove that key or set it to `false` to turn the experiment off.

The app verifies all three payloads again before use; the marker alone is not
trust. Do not copy model files into the app bundle. Keep `source: null` until an
authorized upload has a real immutable IdeaPlexa Hugging Face revision.
