#include "internal.h"
#include "positional.h"
#include "encoder-class.h"
#include <cstring>
#ifdef GGML_METAL_CB_PROFILE
static_assert(sizeof(vt_cohere_position_record)==sizeof(ggml_metal_position_record),"record layout");
static_assert(sizeof(vt_cohere_position_stats)==sizeof(ggml_metal_position_stats),"stats layout");
template<class F>static int32_t position_boundary(F f){try{f();return 0;}catch(const cohere::Failure&e){return e.code;}catch(...){return VT_COHERE_COMPUTE;}}
extern "C" int32_t vt_cohere_position_reset(vt_cohere_model *p,uint32_t mode) {
    return position_boundary([&]{cohere::require(p&&mode<=3);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        cohere::require(m.o.backend==VT_COHERE_METAL&&!m.cb_profile&&!m.encoder_one_cb&&ggml_backend_metal_position_reset(m.backend,mode),VT_COHERE_STATE);m.position_tracking=true;m.position_mode=mode;});
}
static_assert(sizeof(vt_cohere_class_record)==sizeof(ggml_metal_class_record),"class record layout");
static_assert(sizeof(vt_cohere_class_stats)==sizeof(ggml_metal_class_stats),"class stats layout");
extern "C" int32_t vt_cohere_class_stats_read(vt_cohere_model *p,vt_cohere_class_stats *out) {
    return position_boundary([&]{cohere::require(p&&out&&out->struct_size==sizeof(*out)&&out->version==1);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        ggml_metal_class_stats value{};cohere::require(ggml_backend_metal_class_stats(m.backend,&value),VT_COHERE_STATE);std::memcpy(out,&value,sizeof(value));});
}
extern "C" int32_t vt_cohere_class_read(vt_cohere_model *p,uint32_t i,vt_cohere_class_record *out) {
    return position_boundary([&]{cohere::require(p&&out&&out->struct_size==sizeof(*out)&&out->version==1);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        ggml_metal_class_record value{};cohere::require(ggml_backend_metal_class_read(m.backend,i,&value),VT_COHERE_STATE);std::memcpy(out,&value,sizeof(value));});
}
extern "C" int32_t vt_cohere_position_stats_read(vt_cohere_model *p,vt_cohere_position_stats *out) {
    return position_boundary([&]{cohere::require(p&&out&&out->struct_size==sizeof(*out)&&out->version==1);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        ggml_metal_position_stats value{};cohere::require(ggml_backend_metal_position_stats(m.backend,&value),VT_COHERE_STATE);std::memcpy(out,&value,sizeof(value));});
}
extern "C" int32_t vt_cohere_position_read(vt_cohere_model *p,uint32_t i,vt_cohere_position_record *out) {
    return position_boundary([&]{cohere::require(p&&out&&out->struct_size==sizeof(*out)&&out->version==1);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        ggml_metal_position_record value{};cohere::require(ggml_backend_metal_position_read(m.backend,i,&value),VT_COHERE_STATE);std::memcpy(out,&value,sizeof(value));});
}
#endif
