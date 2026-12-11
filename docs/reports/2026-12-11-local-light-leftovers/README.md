# Local Light on macOS leaves nothing on the user's disk

Question: does the shipped Light route (the precompiled `tagger.mlmodelc`,
loaded with `MLModel(contentsOf:)` on the CPU) leave temp copies or caches
behind after a cold load, a take and the idle unload?

Run with `scripts/local-light-leftovers.sh <sidecar> <install_dir> <receipt>`
on an M-series Mac (macOS 27.2.1). The sidecar runs under a unique process
name, so every cache Core ML keys by process name belongs to the run.

## Before the fix (`before-fix.json`)

- The process temp folder stayed empty and no `.mlmodelc` copy appeared in
  the per-user temp folder: the sidecar never compiles a model.
- Every load wrote a 536 MB CPU program (`main_bnns/bnns_program.bnnsir`, the
  weights repacked) to
  `~/Library/Caches/<process>/com.apple.e5rt.e5bundlecache/<os build>/<hash>/`
  on the boot volume, and it stayed after the unload and after exit. In the
  app that folder is the Parakeet sidecar's, shared with the ASR models. No
  public Core ML setting or environment variable turns it off
  (`DARWIN_CACHE_DIR` tried). Known upstream: apple/coremltools#2108.

## The fix

- The entry's build record (`<chip>.e5`) names the model it was built from
  (`…/tagger.mlmodelc/model.mil`), and its hash is fixed per model path.
- The sidecar deletes the entries built from `tagger.mlmodelc` as soon as a
  load ends (success or failure), and sweeps them again at launch in case a
  load was cut short; the launch sweep also removes the folders it emptied.
  Other models' entries are never touched.
- A loaded model keeps its own mapping: three takes after deleting the
  entry gave byte-identical probabilities, in two runs.
- The sidecar accepts only a `tagger.mlmodelc` model path.

## After the fix (`after-fix.json`)

`pass: true`: the take returned `light_probs`, the idle unload ran, nothing
over 64 KiB left anywhere the run could write, no compiled program left, and
after a second launch the process's cache folder is gone.

## In CI, without the model

- `local_light_leaves_no_compiled_copy_in_the_users_cache` (macOS) runs the
  built sidecar's `--light-cache-harness` with the file name the app installs:
  a fake tagger entry is removed, a fake ASR entry is kept, the launch sweep
  leaves no folder, and a `.mlpackage` path is refused.
- `local_light_sidecar_never_compiles_a_model_on_the_users_mac` fails if
  `LightTagger.swift` ever calls `compileModel`.
