# Upstream attribution

`tools/voicetypr-tinyasr` vendors the pure-Rust inference library from
[dkaraush/tinyasr](https://github.com/dkaraush/tinyasr) (Apache License 2.0,
commit `c2e03f26442ab2e4b9e14c3919a85eede2f86d84`), excluding the ~1.3 GB
`models/` directory.

## Local patches

1. **`src/model.rs` (`beam_tdt`):** Fix TDT beam-search blank collapse on
   continuous utterances (`beam >= 3`) where shorter blank-skipping hypotheses
   could outscore full speech hypotheses and return empty output.
2. **`src/kernels.rs` (x86-64)** makes AVX-512 kernels and dispatch opt-in
   with the `avx512` feature. Desktop leaves it off because the Windows
   baseline scan cannot distinguish dispatched code in stripped executables.
   AVX2 and FMA remain available through runtime detection.
3. **`src/kernels.rs` (AArch64)** computes the panel-relative column before
   adding the row offset so a nonzero starting column cannot underflow in
   debug builds. The `threads_same_bits` test exercises this case.
4. **`src/model.rs` (`tdt_moves`):** A hypothesis' best (token, duration) moves
   are picked among legal ones only. The blank, which cannot take duration 0,
   no longer takes the place of a token whose best move scores higher.
5. **`src/kernels.rs` (`IntX86::Avx512VnniVl`):** `vpdpbusd` on ymm for CPUs with
   AVX-512 VNNI + VL but no AVX-VNNI (Ice, Tiger and Rocket Lake, Zen 4). It is
   compiled without the `avx512` feature and must hold no zmm instruction at the
   release `opt-level = 3`: after changing it, disassemble an x86-64 release
   build and look for `%zmm` in `dvnnivl` (`check-cpu-baseline.sh` allows 1000).
6. **`src/zapformer.rs` (`AttnHead`):** Attention is scored 128 queries at a time
   over keys and values packed once, so a head's scratch grows with `t`, not
   `t x t`. The same bits as the whole product.
7. The vendored sources also include Rust 1.92 lint cleanups and use the
   standard library's float methods in unit tests even without default features.
