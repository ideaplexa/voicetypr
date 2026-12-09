# Pinned Local Polish runtime

`source.json` pins the MIT llama.cpp runtime, not model weights. Build on a native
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
lifecycle's argv by reaching the expected missing-model failure. Windows also
checks the generated Release `/MT`/AVX2 project and rejects AVX-512 registers in
disassembly. These checks do **not** prove inference, HTTP readiness, cancellation,
or actual hardware compatibility; no model is downloaded or uploaded here.

Native CI builds an arm64 app/DMG and Windows NSIS installer. The packaged binary
and notice are checked, not just their staging paths. Job summaries record build
minutes and installer bytes. There is no same-commit no-sidecar baseline, so these
are total sizes, not an asserted installer delta. Build timing includes fetch,
configure, compile and verification without a sidecar cache.

The existing macOS Developer ID bundle signing/notarization signs the nested
executable. Windows still has only the existing **Tauri updater signature** on
the installer; that is not Authenticode. No certificate, release trigger, publish
gate or model-upload step is added. Packaging does not start the helper or wire
it into dictation.
