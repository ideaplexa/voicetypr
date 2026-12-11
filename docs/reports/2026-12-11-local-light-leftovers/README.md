# What Local Light leaves on a Mac's disk

Question: does the shipped Light route (the precompiled `tagger.mlmodelc`,
loaded with `MLModel(contentsOf:)` on the CPU) leave temp copies or caches
behind after a cold load, a take and the idle unload?

Run with `scripts/local-light-leftovers.sh <sidecar> <install_dir> <receipt>`
on an M-series Mac (macOS 27.2.1). The sidecar runs under a unique process
name, so every cache Core ML keys by process name belongs to the run.

## Before (`before-fix.json`)

- No temp copies: the process temp folder stayed empty and no `.mlmodelc`
  copy appeared in the per-user temp folder. The sidecar never compiles a
  model; a source `.mlpackage` would be compiled into temp, and the sidecar
  refuses any model path that is not a `tagger.mlmodelc`.
- Core ML's own compiled entry: each load compiles the tagger into a 536 MiB
  CPU program (`main_bnns/bnns_program.bnnsir`) under
  `~/Library/Caches/<process>/com.apple.e5rt.e5bundlecache/<os build>/<hash>/`
  and keeps it, so the next load is a cache hit. The hash follows the model
  path, so another path or version of the tagger adds another 536 MiB entry
  that nothing removed. No public Core ML setting moves or disables it
  (`DARWIN_CACHE_DIR` tried); upstream: apple/coremltools#2108.

## The sweep

- Each entry's build record (`<chip>.e5`) names the model it was built from
  (`…/tagger.mlmodelc/model.mil`, symlinks resolved).
- The sidecar keeps one entry for the tagger: after each load, the newest
  entry naming the path just loaded; at launch, when that path is not known
  yet, the newest entry naming a tagger still on disk. Entries for other or
  removed tagger copies and older duplicates are deleted; the launch sweep
  also removes the folders it empties (`rmdir`, so never a folder in use).
  Entries built from other models (Parakeet ASR) are never touched.
- An entry built by a load killed before its record was written cannot be
  told from another model's, so it stays until macOS purges it.
- Each load is logged with its duration and whether it compiled or hit the
  cache; no path, id or text.

Light's footprint on a Mac: ~553 MiB of model files (536 MiB tagger, 17 MiB tokenizer) plus one ~536 MiB entry, about 1.07 GiB.

## After (`after-fix.json`)

`pass: true`: first load compiled (one tagger entry, 549,220 KiB); a
relaunch kept it; the second load was a cache hit (still one entry); a load
of a second copy at another path (an APFS clone) compiled and the older entry
was swept (still one); once that copy was removed, the launch sweep removed
its entry and the emptied folders; no temp copies at any point.

## Cold process to first polished take (`timing-cold.jsonl`)

Comparative only: load average 7 to 16, no quiet window. Weights in the page
cache, CPU only, three interleaved pairs; the app's retry (50, 100, 200 ms).
Times are from the install check through tokenizer load, sidecar spawn and
model load to the take's probabilities.

| Cache entry | First polished take | Load (warming replies) | Take after idle unload |
|---|---|---|---|
| present | 384, 407, 535 ms | 86, 86, 108 ms (1) | 74 to 94 ms |
| removed (as if macOS purged it) | 891, 1,295, 1,575 ms | 592, 826, 1,231 ms (4 to 7) | 74 to 83 ms |

The tokenizer load (297 to 463 ms) is the largest part of a cache-hit first
take. With the weights not in the page cache and a busy disk, a compile took
minutes in one run here; the take then keeps format.rs's text.

## In CI, without the model

- `local_light_leaves_no_compiled_copy_in_the_users_cache` (macOS) runs the
  built sidecar's `--light-cache-harness` with the file name the app
  installs: after a load one entry survives and it is the current tagger's;
  at launch the newest entry of an installed tagger survives; entries of a
  removed tagger go with their folders; another model's entry is never
  touched; a `.mlpackage` path is refused.
- `local_light_sidecar_never_compiles_a_model_on_the_users_mac` fails if
  `LightTagger.swift` ever calls `compileModel`.
