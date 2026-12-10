# Arm KleidiAI micro-kernels (vendored, unmodified)

Source: https://github.com/ARM-software/kleidiai, tag v1.20.0
(commit 4d2725c91ffcb1ae674196b98660d69d4084bf4f), the version ONNX Runtime 1.28.0 pins.
Licence: Apache-2.0 (LICENSE in this folder). Copyright Arm Limited and/or its affiliates.

Files, copied byte for byte from `kai/ukernels/matmul/`:

- `matmul_clamp_f32_f32p_f32p/kai_matmul_clamp_f32_f32p2vlx1_f32p2vlx1biasf32_sme2_mopa_asm.S`
- `pack/kai_lhs_pack_f32p2vlx1_f32_sme_asm.S`
- `pack/kai_rhs_pack_nxk_f32p2vlx1biasf32_f32_f32_sme_asm.S`

Only the assembly kernels are used. `src/kernels/matmul/sme.rs` replaces the C
wrappers and calls them only after the host reports FEAT_SME2.
