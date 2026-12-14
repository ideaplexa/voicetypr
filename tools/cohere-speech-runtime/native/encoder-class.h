#pragma once
#include "cohere.h"
#ifdef __cplusplus
extern "C" {
#endif
enum vt_cohere_class_region {VT_CLASS_UNCLASSIFIED=0,VT_CLASS_FRONTEND=1,VT_CLASS_FFN1=2,VT_CLASS_ATTENTION=3,VT_CLASS_CONV=4,VT_CLASS_FFN2=5,VT_CLASS_TAIL=6,VT_CLASS_STATUS=7};
enum vt_cohere_class_kind {VT_KIND_UNCLASSIFIED=0,VT_KIND_FFN_GEMM=1,VT_KIND_ATTN_PROJECTION=2,VT_KIND_ATTN_QK=3,VT_KIND_ATTN_AV=4,VT_KIND_POSITIONAL=5,VT_KIND_POINTWISE=6,VT_KIND_DEPTHWISE=7,VT_KIND_ELEMENTWISE_NORM=8,VT_KIND_LAYOUT=9,VT_KIND_IM2COL=10,VT_KIND_SOFTMAX=11,VT_KIND_STATUS=12,VT_KIND_MIXED=13};
typedef struct {
    uint32_t struct_size,version,graph,cb,layer,region,class_id,detailed,first_node,nodes,mixed,valid;
    uint64_t dispatches,barriers,start_ns,end_ns,raw_start,raw_end,cpu0,gpu0,cpu1,gpu1;
} vt_cohere_class_record;
typedef struct {
    uint32_t struct_size,version,mode,reserved;
    uint64_t graphs,records,preflight_spans,tagged_nodes,encoded_nodes,dispatches,barriers,missing,coverage_errors,split_passes;
} vt_cohere_class_stats;
int32_t vt_cohere_class_stats_read(vt_cohere_model *,vt_cohere_class_stats *);
int32_t vt_cohere_class_read(vt_cohere_model *,uint32_t,vt_cohere_class_record *);
#ifdef __cplusplus
}
static_assert(sizeof(vt_cohere_class_record)==128,"class record ABI");
static_assert(sizeof(vt_cohere_class_stats)==96,"class stats ABI");
#endif
