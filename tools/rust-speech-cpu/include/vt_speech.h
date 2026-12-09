#ifndef VT_SPEECH_H
#define VT_SPEECH_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

typedef struct vt_speech_handle vt_speech_handle;
enum {
    VT_OK=0, VT_PENDING=1, VT_BUFFER=2, VT_CANCELLED=3, VT_ARGUMENT=4,
    VT_VERSION=5, VT_MODEL=6, VT_BACKEND=7, VT_LIMIT=8, VT_STATE=9,
    VT_NUMERICAL=10, VT_TOKENIZER=11, VT_INTERNAL=12, VT_GENERATION=13,
    VT_BUSY=14, VT_FRONTEND=15, VT_FLOATING_POINT=16
};
enum { VT_F32=1, VT_ROWQ8=2 };
enum { VT_GGML_PINNED=1, VT_NEMO240=2 };
enum { VT_AUTO=0, VT_SCALAR=1, VT_AVX2=2, VT_AVX_VNNI=3, VT_NEON_DOTPROD=4 };
typedef struct {
    uint32_t size, version, precision, frontend, backend, max_samples;
} vt_speech_options_v1;
typedef struct {
    vt_speech_options_v1 base;
    uint32_t threads;
} vt_speech_options_v2;
typedef struct {
    uint32_t size, version, backend, precision;
} vt_speech_info_v1;
typedef struct {
    uint32_t size, version;
    uint64_t generation;
    uint32_t text_bytes, token_count, step_count, reserved;
    uint64_t stage_ns[3];
} vt_speech_summary_v1;
typedef struct {
    uint32_t frame, token, token_runner_up;
    float token_margin;
    uint32_t duration, duration_runner_up;
    float duration_margin;
    uint32_t advanced_frames, forced_symbol_limit;
} vt_speech_step_v1;

/* Set size=sizeof(the v1 struct), version=1 in options/info/summary.
 * Host threaded load: options_v2.base.size=sizeof(options_v2), version=2;
 * threads=1,2,4,8. Pass &options_v2.base. V1 always runs one thread.
 * Feature-off builds reject threads>1. A model owns and joins its fixed pool;
 * sessions retain that model. Dense output-row partitions never split sums.
 * Pointers must be aligned, live and readable/writable for their lengths;
 * writable buffers and handle storage must not alias any inputs or each other.
 * Model bytes are borrowed only during synchronous load; no lease afterward.
 * Model and session out-handles are null on failure. */
uint32_t vt_speech_v1_load(const uint8_t *bytes, uint64_t len,
    const vt_speech_options_v1 *options, vt_speech_handle **out,
    vt_speech_info_v1 *info);
uint32_t vt_speech_v1_session(const vt_speech_handle *model,
    uint64_t generation, vt_speech_handle **out);
/* Mono 16-kHz F32 only. Partial feed buffers; end=1 finalizes synchronously.
 * An empty final feed finalizes earlier samples; a wholly empty input fails.
 * Once a valid end=1 call enters Feeding, append/finalization errors discard
 * buffered PCM and are terminal: result returns that error, never PENDING.
 * Bad nonfinal chunks leave the prior PCM/state available for a retry.
 * Invalid handle/generation/end arguments do not change session state.
 * Only cancel may be invoked concurrently with feed/result. */
uint32_t vt_speech_v1_feed(const vt_speech_handle *session, uint64_t generation,
    const float *samples, uint32_t n, uint32_t end);
/* Non-NUL-terminated UTF-8. Capacities are elements, not bytes (except text).
 * Pass NULL/0 for a size query; VT_BUFFER (or VT_OK for empty final) fills
 * summary. No partial copy. Timings are zero without the host feature. */
uint32_t vt_speech_v1_result(const vt_speech_handle *session, uint64_t generation,
    vt_speech_summary_v1 *summary, uint8_t *text, uint32_t text_capacity,
    uint32_t *tokens, uint32_t token_capacity,
    vt_speech_step_v1 *steps, uint32_t step_capacity);
uint32_t vt_speech_v1_cancel(const vt_speech_handle *session, uint64_t generation);
/* Exactly once per non-null returned handle. Never concurrent with any use of
 * the same handle. A session retains model storage and may outlive the model
 * handle. NULL is a no-op; stale/dangling or fabricated pointers are invalid. */
void vt_speech_v1_free(vt_speech_handle *handle);

#ifdef __cplusplus
}
#endif
#endif
