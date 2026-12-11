#pragma once
#include "cohere.h"
#ifdef __cplusplus
extern "C" {
#endif
typedef struct {
    uint32_t struct_size,version,graph,domain,layer,block,projection,decision,span,valid,src0_type,src1_type;
    uint64_t k,m,n,flops,payload_bytes,start_ns,end_ns,raw_start,raw_end,cpu0,gpu0,cpu1,gpu1,dispatches;
} vt_cohere_position_record;
typedef struct {
    uint32_t struct_size,version,mode,reserved;
    uint64_t graphs,records,expected,missing,coverage_errors,split_passes;
} vt_cohere_position_stats;
int32_t vt_cohere_position_reset(vt_cohere_model *,uint32_t mode);
int32_t vt_cohere_position_stats_read(vt_cohere_model *,vt_cohere_position_stats *);
int32_t vt_cohere_position_read(vt_cohere_model *,uint32_t index,vt_cohere_position_record *);
#ifdef __cplusplus
}
static_assert(sizeof(vt_cohere_position_record)==160,"position record ABI");
static_assert(sizeof(vt_cohere_position_stats)==64,"position stats ABI");
#endif
