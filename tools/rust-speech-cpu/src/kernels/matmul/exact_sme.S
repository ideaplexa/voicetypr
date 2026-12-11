#if defined(__APPLE__)
#define FN(name) _##name
#else
#define FN(name) name
#endif
    .arch_extension sme-f64f64
    .text
    .p2align 4
    .globl FN(vt_sme_f64_block)
#if !defined(__APPLE__)
    .type FN(vt_sme_f64_block), %function
#endif
// void vt_sme_f64_block(const double* a, const double* w, size_t depth, double* c)
// a: depth groups of 2*VL doubles (one per output row), w: depth groups of 2*VL doubles
// (one per output column); c: (2*VL) x (2*VL) doubles, row-major, overwritten.
// Each output is the in-order fused multiply-add chain from zero over depth.
FN(vt_sme_f64_block):
    stp d8, d9, [sp, #-64]!
    stp d10, d11, [sp, #16]
    stp d12, d13, [sp, #32]
    stp d14, d15, [sp, #48]
    smstart
    zero {za}
    ptrue p0.d
    cbz x2, 2f
1:
    ld1d {z0.d}, p0/z, [x0]
    ld1d {z1.d}, p0/z, [x0, #1, mul vl]
    ld1d {z2.d}, p0/z, [x1]
    ld1d {z3.d}, p0/z, [x1, #1, mul vl]
    fmopa za0.d, p0/m, p0/m, z0.d, z2.d
    fmopa za1.d, p0/m, p0/m, z0.d, z3.d
    fmopa za2.d, p0/m, p0/m, z1.d, z2.d
    fmopa za3.d, p0/m, p0/m, z1.d, z3.d
    addvl x0, x0, #2
    addvl x1, x1, #2
    subs x2, x2, #1
    b.ne 1b
2:
    cntd x5
    lsl x6, x5, #4
    mul x7, x5, x6
    add x7, x3, x7
    mov w12, #0
3:
    st1d {za0h.d[w12, 0]}, p0, [x3]
    st1d {za1h.d[w12, 0]}, p0, [x3, x5, lsl #3]
    st1d {za2h.d[w12, 0]}, p0, [x7]
    st1d {za3h.d[w12, 0]}, p0, [x7, x5, lsl #3]
    add x3, x3, x6
    add x7, x7, x6
    add w12, w12, #1
    cmp x12, x5
    b.lt 3b
    smstop
    ldp d14, d15, [sp, #48]
    ldp d12, d13, [sp, #32]
    ldp d10, d11, [sp, #16]
    ldp d8, d9, [sp], #64
    ret
#if !defined(__APPLE__)
    .size FN(vt_sme_f64_block), .-FN(vt_sme_f64_block)
#endif
#if defined(__ELF__)
    .section .note.GNU-stack,"",%progbits
#endif
