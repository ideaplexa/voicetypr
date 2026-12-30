# Upstream attribution

`tools/voicetypr-tinyasr` vendors the pure-Rust inference library from
[dkaraush/tinyasr](https://github.com/dkaraush/tinyasr) (Apache License 2.0,
commit `c2e03f26442ab2e4b9e14c3919a85eede2f86d84`), excluding the ~1.3 GB
`models/` directory.

## Local patches

1. **`src/model.rs` (`beam_tdt`):** Fix TDT beam-search blank collapse on
   continuous utterances (`beam >= 3`) where shorter blank-skipping hypotheses
   could outscore full speech hypotheses and return empty output.
