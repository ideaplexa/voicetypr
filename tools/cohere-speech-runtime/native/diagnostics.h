#pragma once
#include "cohere.h"
enum { VT_COHERE_SELF_KV_GROW = 16 };
#ifdef __cplusplus
extern "C" {
#endif

/* Private parity harness only. Each optional output is (NULL,0) or a disjoint
 * exact-size frame-major F32 buffer. Output bytes are valid only on OK. */
int32_t vt_cohere_debug_encode(vt_cohere_session *, const float *mel, size_t mel_count,
                              uint32_t frames, uint32_t valid_frames,
                              float *final_encoder, size_t final_encoder_count,
                              float *projected_encoder, size_t projected_count);

/* Private residency measurement only. base is borrowed until callback return;
 * query VM metadata but never log addresses or contents. stage=1 is before CPU
 * touch (zero counters), stage=2 after. Existing ledger reserved uses the same
 * stages, with zero for normal checkpoints. Callbacks must not reenter native.
 * os_page_bytes comes from the host OS; no second arena is allocated. */
typedef void (*vt_cohere_arena_fn)(void *user, const void *base, uint64_t bytes,
                                 uint32_t stage, uint64_t pages, uint64_t reads);
int32_t vt_cohere_probe_run_memory(vt_cohere_model *, uint32_t cycles,
                                   uint64_t os_page_bytes, vt_cohere_observe_fn,
                                   vt_cohere_arena_fn, void *user);

/* Private full-model experiment. At most four such sessions per shared model.
 * Streamed NATIVE_DOT models only. Callback/user lifetime extends to free;
 * no callback may reenter any call on this model (including stats). The host
 * aggregates other sessions' previously captured cache sizes. Reset preserves
 * the opt-in/observer and releases caches; free releases the experiment slot. */
int32_t vt_cohere_session_create_experiment(vt_cohere_model *, uint64_t os_page_bytes,
                                           vt_cohere_observe_fn, vt_cohere_arena_fn,
                                           void *user, vt_cohere_session **);
enum vt_cohere_diagnostic_policy { VT_COHERE_RESIDENCY=0, VT_COHERE_CLEAN=1, VT_COHERE_PROFILE=2 };
enum vt_cohere_profile_bucket {
    VT_COHERE_PROFILE_BUILD=0, VT_COHERE_PROFILE_ARENA=1, VT_COHERE_PROFILE_INPUT=2,
    VT_COHERE_PROFILE_COMPUTE=3, VT_COHERE_PROFILE_READBACK=4, VT_COHERE_PROFILE_FINITE=5,
    VT_COHERE_PROFILE_DESTROY=6, VT_COHERE_PROFILE_GROWTH=7
};
typedef struct {
    uint32_t struct_size, version;
    uint64_t calls[8], nanoseconds[8], bytes[8];
} vt_cohere_profile;
int32_t vt_cohere_session_create_experiment_policy(vt_cohere_model *, uint64_t os_page_bytes,
                                                   vt_cohere_observe_fn, vt_cohere_arena_fn,
                                                   void *user, uint32_t policy, vt_cohere_session **);
int32_t vt_cohere_session_profile(vt_cohere_session *, vt_cohere_profile *, uint32_t reset);
enum vt_cohere_decoder_execution { VT_COHERE_DECODER_REFERENCE=0, VT_COHERE_DECODER_FAST=1 };
int32_t vt_cohere_session_decoder_execution(vt_cohere_session *, uint32_t mode);
enum vt_cohere_subsampler_execution { VT_COHERE_SUBSAMPLER_REFERENCE=0, VT_COHERE_SUBSAMPLER_POINTWISE=1 };
int32_t vt_cohere_session_subsampler_execution(vt_cohere_session *, uint32_t mode);
enum vt_cohere_depthwise_execution { VT_COHERE_DEPTHWISE_REFERENCE=0, VT_COHERE_DEPTHWISE_DIRECT=1 };
int32_t vt_cohere_session_depthwise_execution(vt_cohere_session *, uint32_t mode);
enum vt_cohere_frontend_layout { VT_COHERE_FRONTEND_REFERENCE=0, VT_COHERE_FRONTEND_CHANNEL_FAST=1 };
int32_t vt_cohere_session_frontend_layout(vt_cohere_session *, uint32_t mode);
enum vt_cohere_encoder_execution { VT_COHERE_ENCODER_REFERENCE=0, VT_COHERE_ENCODER_RESIDENT=1, VT_COHERE_ENCODER_VALIDATE=2 };
enum vt_cohere_greedy_policy { VT_COHERE_GREEDY_OFF=0, VT_COHERE_GREEDY_N8=1 };
enum vt_cohere_greedy_stop { VT_COHERE_GREEDY_CONTINUE=0, VT_COHERE_GREEDY_EOS=1, VT_COHERE_GREEDY_TOKEN_LIMIT=2 };
typedef struct { uint32_t token,runner_up; float margin; uint32_t reserved; } vt_cohere_greedy_decision;
typedef struct {
    uint32_t struct_size,version; uint64_t generation;
    uint32_t count,position,generated,stop;
    vt_cohere_greedy_decision decisions[8];
} vt_cohere_greedy_chunk;
typedef struct {
    uint32_t struct_size,version,nodes,executed_steps,committed_steps,reserved;
    uint64_t generation,arena_bytes,readback_bytes,submission_calls,self_cache_bytes;
} vt_cohere_greedy_stats;
int32_t vt_cohere_session_greedy_policy(vt_cohere_session *,uint32_t);
int32_t vt_cohere_greedy_begin(vt_cohere_session *,uint64_t,const int32_t *,uint32_t,uint32_t,uint32_t,vt_cohere_greedy_chunk *);
int32_t vt_cohere_greedy_next(vt_cohere_session *,uint64_t,uint32_t,vt_cohere_greedy_chunk *);
int32_t vt_cohere_session_greedy_stats(vt_cohere_session *,vt_cohere_greedy_stats *);
typedef struct {
    uint32_t struct_size,version,nodes,checkpoint_count;
    uint64_t arena_bytes,status_read_bytes,submission_calls,metadata_bytes;
} vt_cohere_encoder_stats;
int32_t vt_cohere_session_encoder_execution(vt_cohere_session *,uint32_t mode);
int32_t vt_cohere_session_encoder_stats(vt_cohere_session *,vt_cohere_encoder_stats *);
int32_t vt_cohere_session_encoder_checkpoint(vt_cohere_session *,uint32_t index,float *,size_t count);

enum vt_cohere_memory_stage {
    VT_COHERE_MEM_WEIGHTS=1, VT_COHERE_MEM_ARENA=2, VT_COHERE_MEM_CACHE=3,
    VT_COHERE_MEM_GROWTH=4, VT_COHERE_MEM_METADATA=5, VT_COHERE_MEM_HOST=6
};
enum vt_cohere_runtime_event {
    VT_COHERE_EVENT_BACKEND=1, VT_COHERE_EVENT_UPLOAD=2, VT_COHERE_EVENT_PREPARE=3,
    VT_COHERE_EVENT_COMPUTE=4, VT_COHERE_EVENT_ENCODE=5, VT_COHERE_EVENT_DECODE=6
};
typedef struct {
    uint64_t needed_bytes, available_bytes;
    uint32_t stage, reserved;
} vt_cohere_memory_failure;
typedef int32_t (*vt_cohere_admit_fn)(void *, uint32_t stage, uint64_t needed_bytes, uint64_t *available_bytes);
typedef void (*vt_cohere_event_fn)(void *, uint32_t stage, uint32_t edge);
typedef struct {
    uint32_t struct_size, version;
    uint64_t page_bytes;
    vt_cohere_admit_fn admit;
    vt_cohere_event_fn event;
    void *user;
    vt_cohere_memory_failure *failure;
} vt_cohere_runtime_hooks;
/* Hooks/failure/user remain valid through the last model/session free. admit
 * checks incremental allocation bytes, not a second charge for live buffers.
 * Available is a fresh advisory snapshot, not an OS reservation. No reentry.
 * Events:1 begin,2 success,3 failure; use a host monotonic clock. COMPUTE
 * includes lazy Metal pipeline compilation; it is not pure kernel time. */
int32_t vt_cohere_model_create_streamed_admitted(const vt_cohere_config *, const vt_cohere_options *,
                                                const vt_cohere_tensor *, size_t, vt_cohere_read_fn,
                                                void *reader_user, const vt_cohere_runtime_hooks *,
                                                vt_cohere_model **);

#ifdef __cplusplus
}
#endif

#ifdef GGML_METAL_CB_PROFILE
#include "ggml-metal-profile.h"
#ifdef __cplusplus
extern "C" {
#endif
int32_t vt_cohere_cb_profile(vt_cohere_model *,uint32_t action,uint32_t row,ggml_metal_cb_stats *);
#ifdef __cplusplus
}
#endif
#endif

#ifdef GGML_METAL_CB_PROFILE
#ifdef __cplusplus
extern "C" {
#endif
int32_t vt_cohere_cb_groups(vt_cohere_model *,uint32_t phase,uint32_t layer);
int32_t vt_cohere_cb_group_count(vt_cohere_model *,uint32_t *);
int32_t vt_cohere_cb_group_read(vt_cohere_model *,uint32_t,ggml_metal_group_record *);
int32_t vt_cohere_dispatch_select(vt_cohere_model *,uint32_t row);
int32_t vt_cohere_decoder_one_cb(vt_cohere_model *,uint32_t enabled);
int32_t vt_cohere_encoder_one_cb(vt_cohere_model *,uint32_t enabled);
int32_t vt_cohere_session_encoder_layout(vt_cohere_session *,uint32_t mode);
int32_t vt_cohere_session_decoder_partition(vt_cohere_session *,uint32_t mode);
int32_t vt_cohere_dispatch_stats(vt_cohere_model *,uint32_t row,ggml_metal_dispatch_stats *);
int32_t vt_cohere_dispatch_count(vt_cohere_model *,uint32_t *);
int32_t vt_cohere_dispatch_read(vt_cohere_model *,uint32_t index,ggml_metal_dispatch_record *);
#ifdef __cplusplus
}
#endif
#endif
