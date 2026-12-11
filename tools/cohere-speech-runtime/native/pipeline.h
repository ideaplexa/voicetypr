#pragma once
#include "diagnostics.h"
#ifdef __cplusplus
extern "C" {
#endif
typedef struct {
    uint32_t struct_size,version;
    uint64_t generation;
    uint32_t count,position,generated,stop;
    vt_cohere_greedy_decision decisions[506];
} vt_cohere_pipeline_result;
typedef struct {
    uint32_t struct_size,version;
    uint32_t scheduled_steps,executed_steps,committed_steps,skipped_steps;
    uint32_t terminal_chunk_extra,submitted_tickets,completed_tickets,highwater;
    uint32_t ahead2_receipts,ahead2_eligible,failed_cb,missing_timestamps;
    uint64_t generation,arena_peak_bytes,metadata_peak_bytes,control_bytes;
    uint64_t dispatches_encoded,dispatches_executed,barriers_encoded;
    uint64_t cb_created,cb_completed,cb_envelope_union_ns,cb_envelope_span_ns;
    uint64_t host_prepare_ns,host_submit_ns,host_collect_ns,drain_ns;
    uint64_t receipt_hash,coverage_errors;
    uint64_t chain_wall_ns,controller_dispatches;
} vt_cohere_pipeline_stats;
int32_t vt_cohere_pipeline_run(vt_cohere_session *,uint64_t generation,
    const float *mel,size_t count,uint32_t frames,uint32_t valid,
    const int32_t *prompt,uint32_t prompt_count,uint32_t eos,uint32_t limit,
    vt_cohere_pipeline_result *,vt_cohere_pipeline_stats *);
#ifdef __cplusplus
}
static_assert(sizeof(vt_cohere_pipeline_result)==8128,"pipeline result ABI");
static_assert(sizeof(vt_cohere_pipeline_stats)==208,"pipeline stats ABI");
#endif
