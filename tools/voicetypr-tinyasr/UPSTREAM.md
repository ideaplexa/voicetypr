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
4. The vendored sources also include Rust 1.92 lint cleanups and use the
   standard library's float methods in unit tests even without default features.
