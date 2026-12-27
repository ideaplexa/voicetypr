#ifndef VT_NANO_H
#define VT_NANO_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Cohere Transcribe 2 Nano: the backend-agnostic C boundary of the static
 * library. Both backends run the resident encoder graph and greedy N8. Metal
 * adds the fused encoder layout, decoder partition 1 and the spec-v1 prefix
 * drafter when the CTC head is loaded. Model and head paths are UTF-8.
 * Status codes are vt_cohere_status values. One thread owns a vt_nano and
 * calls every function except the caller-owned cancel word. */

enum { VT_NANO_PROMPT = 6, VT_NANO_EOS = 3, VT_NANO_LIMIT = 506, VT_NANO_MAX_FRAMES = 3501, VT_NANO_MEL_BINS = 128 };

typedef struct vt_nano vt_nano;

typedef struct {
    uint32_t frames, tokens, passes, accepted, spec, first_token;
    uint64_t encode_us, decode_us;
} vt_nano_stats;

typedef void (*vt_nano_first_token_fn)(void *user);

/* The backend the next vt_nano_open uses, as a vt_cohere_backend: Metal when
 * built with it, else CPU. VT_COHERE_BACKEND=cpu or metal overrides; asking for
 * Metal in a build without it makes the open fail VT_COHERE_UNSUPPORTED. */
uint32_t vt_nano_backend(void);

/* head_weights and head_bias may both be NULL for plain greedy N8. A head that
 * fails to load, or any head on CPU, leaves the model on plain N8; *spec reports which. */
int32_t vt_nano_open(const char *model_path, const char *head_weights, const char *head_bias,
                     vt_nano **out, uint32_t *spec);

/* mel is frames x 128 floats in channel-fast order from the Rust frontend.
 * cancel is read with acquire ordering between passes; nonzero stops the take
 * with VT_COHERE_CANCELLED. on_first_token runs once, on this thread, as soon as
 * the first decoded token exists. tokens receives the ids without EOS. */
int32_t vt_nano_transcribe(vt_nano *, const float *mel, size_t mel_count, uint32_t frames,
                           uint32_t valid, const int32_t *prompt, uint32_t plain,
                           const uint32_t *cancel, vt_nano_first_token_fn on_first_token,
                           void *user, uint32_t *tokens, size_t token_capacity,
                           size_t *token_count, vt_nano_stats *stats);

void vt_nano_free(vt_nano *);

/* Test entry points. Parity compares the cached verifier's records byte for byte
 * with rebuild-per-pass ones across span buckets; *compared counts records.
 * The self-test covers cache keying, eviction and the width knob, without a model. */
int32_t vt_nano_verify_parity(vt_nano *, const float *mel, size_t mel_count, uint32_t frames,
                              uint32_t valid, const int32_t *prompt, uint32_t *compared);
int32_t vt_verify_cache_selftest(void);

#ifdef __cplusplus
}
#endif

#endif
