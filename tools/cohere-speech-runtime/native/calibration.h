#pragma once
#include "cohere.h"
#ifdef __cplusplus
extern "C" {
#endif
typedef struct vt_cohere_calibration vt_cohere_calibration;
typedef struct {
    uint32_t struct_size,version,repeats,reserved;
    uint64_t elapsed_ns,input_hash,weight_hash,output_hash,work_items,validations;
} vt_cohere_calibration_sample;
int32_t vt_cohere_calibration_create(vt_cohere_model *,vt_cohere_calibration **);
int32_t vt_cohere_calibration_run(vt_cohere_calibration *,uint32_t,vt_cohere_calibration_sample *);
void vt_cohere_calibration_free(vt_cohere_calibration *);
#ifdef __cplusplus
}
static_assert(sizeof(vt_cohere_calibration_sample)==64,"calibration ABI");
#endif
