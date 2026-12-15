# Vendored tauri-plugin-store

This folder is tauri-plugin-store **2.4.4** as published on crates.io
(upstream tag `store-v2.4.4`, commit `03afae6d7275030a708eaedd39f0e604ccb901f3`,
`plugins/store` in tauri-apps/plugins-workspace). `src-tauri/Cargo.toml` uses it
through `[patch.crates-io]`.

Exit snapshots the open store handles before saving. Keep both the registry and
resource table unlocked while waiting for a store: a concurrent change notifies
through the registry and another open can be queued for its write lock. On last
handle drop, release the debounce sender lock before calling `save`, which takes
that same lock if a change restarted autosave during shutdown.

The main change from upstream is in `src/store.rs`: `StoreInner::save` writes
through `write_atomic`. It writes a new sibling temp file (unique per save, created
owner-only on Unix, another name picked if one is taken), syncs it, gives it the store file's permissions, and renames it
over the store file, then syncs the folder on Unix. A symlinked store file keeps its
link (the target is replaced, even a target that does not exist yet), and on Windows a rename blocked for a moment by
another handle is retried a few times. Upstream uses `fs::write`, which
truncates the file first, so a crash or failed write can leave settings empty or
half-written. Every save path goes through `save`: our explicit saves, the
plugin's debounced autosave, its save-all on exit, and the frontend `save` command.

A second local change, kept out of the upstream patch: `src/lib.rs` no longer logs
the store's path when the save on exit fails (Voicetypr logs no file paths).

`Store::save_changes` writes a candidate map under the store lock before exposing
the changes in memory. It keeps a failed telemetry opt-in out of concurrent,
debounced and exit saves. This is a silent cache replacement: no `store://change`
notifications, which would reacquire the registry while exit waits on the store.
Consent is read through the native status command. A decline intentionally stays
in memory on failure.

The example app, the JS sources, the banner and the crate's `Cargo.lock` were left out.
The licence files are kept unchanged: the crate is `Apache-2.0 OR MIT`.

Drop this folder and the `[patch.crates-io]` entry once upstream supports both
atomic saves and commit-before-publish updates. Until then, reapply the local
changes above when bumping the plugin.
