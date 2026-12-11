#ifndef VT_COHERE_NATIVE_H
#define VT_COHERE_NATIVE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum vt_cohere_status {
    VT_COHERE_OK = 0,
    VT_COHERE_INVALID = 1,
    VT_COHERE_TENSOR = 2,
    VT_COHERE_UNSUPPORTED = 3,
    VT_COHERE_MEMORY = 4,
    VT_COHERE_COMPUTE = 5,
    VT_COHERE_CANCELLED = 6,
    VT_COHERE_STATE = 7,
    VT_COHERE_LIMIT = 8,
    VT_COHERE_READ = 9,
    VT_COHERE_MEMORY_REFUSED = 10
};

enum vt_cohere_dtype {
    VT_COHERE_F32 = 0,
    VT_COHERE_F16 = 1,
    VT_COHERE_BF16 = 2,
    VT_COHERE_Q8_0 = 3,
    VT_COHERE_Q4_0 = 4,
    VT_COHERE_Q4_K = 5,
    VT_COHERE_Q5_K = 6
};

enum vt_cohere_backend { VT_COHERE_CPU = 0, VT_COHERE_METAL = 1 };
enum vt_cohere_quant_mode {
    VT_COHERE_NATIVE_DOT = 0,
    VT_COHERE_DEQUANT_F32 = 1
};

typedef struct {
    uint32_t struct_size, version;
    uint32_t encoder_hidden, encoder_layers, encoder_heads, encoder_ff;
    uint32_t decoder_hidden, decoder_layers, decoder_heads, decoder_kv_heads;
    uint32_t decoder_head_dim, decoder_ff, vocab_size, mel_bins;
    uint32_t subsampling_channels, subsampling_stages, subsampling_kernel;
    uint32_t subsampling_stride, convolution_kernel;
    float encoder_epsilon, decoder_epsilon, rope_theta;
} vt_cohere_config;

typedef struct {
    uint32_t struct_size, version;
    uint32_t backend, threads, quant_mode, max_frames, max_tokens;
    uint64_t max_dequant_tensor_bytes;
} vt_cohere_options;

typedef struct {
    uint32_t struct_size, version;
    const char * name;
    size_t name_len;
    uint32_t dtype, rank;
    uint64_t shape[4];
    const void * data;
    size_t data_bytes;
} vt_cohere_tensor;

typedef struct {
    uint32_t struct_size, version;
    uint32_t backend, quant_mode;
    uint64_t weight_bytes, cache_bytes, scratch_bytes;
    uint64_t largest_dequant_tensor_bytes;
    uint32_t encoded_frames, decoded_tokens;
} vt_cohere_stats;

typedef struct vt_cohere_model vt_cohere_model;
typedef struct vt_cohere_session vt_cohere_session;

int32_t vt_cohere_model_create(const vt_cohere_config *, const vt_cohere_options *,
                             const vt_cohere_tensor *, size_t, vt_cohere_model **);
void vt_cohere_model_free(vt_cohere_model *);
typedef int32_t (*vt_cohere_read_fn)(void *user, size_t descriptor_index,
                                    uint64_t tensor_offset, void *dst, size_t bytes);
/* Synchronous. data must be NULL; reader fills exactly bytes or returns an error.
 * No retained reader/descriptors. Offsets are within the named tensor. */
int32_t vt_cohere_model_create_streamed(const vt_cohere_config *, const vt_cohere_options *,
                                       const vt_cohere_tensor *, size_t, vt_cohere_read_fn,
                                       void *reader_user, vt_cohere_model **);
enum vt_cohere_probe_phase {
    VT_COHERE_LOADED = 1, VT_COHERE_TOUCH, VT_COHERE_FRONTEND, VT_COHERE_ENCODER,
    VT_COHERE_BRIDGE, VT_COHERE_CACHE, VT_COHERE_FIRST_STEP, VT_COHERE_LAST_STEP,
    VT_COHERE_RESET
};
typedef struct {
    uint32_t struct_size, version, phase, cycle, backend, quant_mode, storage_mode, reserved;
    uint64_t weight_payload, weight_bank, upload_staging, weight_bytes_touched;
    uint64_t cache_bank, graph_arena, graph_metadata, host_data, first_conv, depthwise_im2col;
} vt_cohere_probe_sample;
/* Observer is synchronous, borrowed and non-reentrant. Numeric graph checkpoints
 * supplement (never replace) continuous host OS footprint measurement. */
typedef void (*vt_cohere_observe_fn)(void *, const vt_cohere_probe_sample *);
int32_t vt_cohere_probe_run(vt_cohere_model *, uint32_t cycles, vt_cohere_observe_fn, void *);
int32_t vt_cohere_session_create(vt_cohere_model *, vt_cohere_session **);
void vt_cohere_session_free(vt_cohere_session *);
int32_t vt_cohere_encode(vt_cohere_session *, const float * mel, size_t mel_count,
                        uint32_t frames, uint32_t valid_frames);
int32_t vt_cohere_decode(vt_cohere_session *, int32_t token, float * logits,
                        size_t logits_count);
int32_t vt_cohere_session_reset(vt_cohere_session *);
void vt_cohere_session_cancel(vt_cohere_session *);
int32_t vt_cohere_session_stats(vt_cohere_session *, vt_cohere_stats *);

#ifdef __cplusplus
}
#endif
#endif
