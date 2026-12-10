# Arm KleidiAI micro-kernels (vendored, unmodified)

Source: https://github.com/ARM-software/kleidiai, tag v1.29.0
(commit 13cd35993d8439143aff1e756a862d366acded0d). The three f32 files are byte-identical
in v1.20.0 (commit 4d2725c91ffcb1ae674196b98660d69d4084bf4f), the version ONNX Runtime
1.28.0 pins; the two u8 files first appear after it.
Licence: Apache-2.0 (LICENSE in this folder). Copyright Arm Limited and/or its affiliates.

Files, copied byte for byte from `kai/ukernels/matmul/`:

- `matmul_clamp_f32_f32p_f32p/kai_matmul_clamp_f32_f32p2vlx1_f32p2vlx1biasf32_sme2_mopa_asm.S`
- `pack/kai_lhs_pack_f32p2vlx1_f32_sme_asm.S`
- `pack/kai_rhs_pack_nxk_f32p2vlx1biasf32_f32_f32_sme_asm.S`
- `matmul_i32_u8p_u8p/kai_kernel_matmul_i32_u8p4vsx4_u8p4vsx4_i32_i32_8vsx8vs_sme2_mopa_asm.S`
- `pack/kai_matmul_pack_rows_x8p4vsx4_x8_sme_asm.S`

Only the assembly kernels are used. `src/kernels/matmul/sme.rs` replaces the C
wrappers and calls them only after the host reports FEAT_SME2.
