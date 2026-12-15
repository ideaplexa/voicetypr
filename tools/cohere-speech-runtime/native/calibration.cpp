#include "internal.h"
#include "calibration.h"
#include "calibration-completion.h"
#ifdef VT_COHERE_HAS_METAL
#include "ggml-metal.h"
#endif
#include <chrono>
#include <cstdlib>
#include <cstring>

namespace {
bool completed_ok(cohere::Model &m) {
#if defined(VT_COHERE_HAS_METAL) && defined(VT_COHERE_RESIDENT_ENCODER)
    if(m.o.backend==VT_COHERE_METAL)return ggml_backend_metal_cohere_completed_ok(m.backend);
#endif
    return m.o.backend==VT_COHERE_CPU;
}
uint64_t digest(const void *data,size_t bytes) {
    const auto p=static_cast<const uint8_t *>(data);uint64_t hash=14695981039346656037ull;
    for(size_t i=0;i<bytes;++i){hash^=p[i];hash*=1099511628211ull;}return hash;
}
template<class F> int32_t boundary(F &&f) noexcept {
    try {f();return VT_COHERE_OK;}catch(const cohere::Failure&e){return e.code;}
    catch(const std::bad_alloc&){return VT_COHERE_MEMORY;}catch(...){return VT_COHERE_COMPUTE;}
}
}
struct vt_cohere_calibration {
    std::shared_ptr<cohere::Model> model;
    cohere::Session session;
    cohere::Context weight_context;
    cohere::Buffer weight_buffer;
    std::unique_ptr<cohere::Graph> graph;
    cohere::Tensor output=nullptr;
    std::vector<float> readback;
    uint64_t input_hash=0,weight_hash=0,output_hash=0,validations=0;
    explicit vt_cohere_calibration(std::shared_ptr<cohere::Model> m):model(std::move(m)),session(model),weight_context(4*ggml_tensor_overhead()) {}
};
extern "C" int32_t vt_cohere_calibration_create(vt_cohere_model *p,vt_cohere_calibration **out) {
    if(out)*out=nullptr;
    return boundary([&] {
        cohere::require(p&&out);auto m=p->value;std::lock_guard<std::mutex> lock(m->mutex);
        if(m->o.backend==VT_COHERE_METAL)
            cohere::require(m->calibration_baseline_policy&&std::getenv("GGML_METAL_TENSOR_DISABLE")&&!std::getenv("GGML_METAL_TENSOR_ENABLE"),VT_COHERE_UNSUPPORTED);
#ifndef VT_COHERE_RESIDENT_ENCODER
        cohere::require(m->o.backend!=VT_COHERE_METAL,VT_COHERE_UNSUPPORTED);
#endif
#ifdef GGML_METAL_CB_PROFILE
        cohere::require(m->o.backend!=VT_COHERE_METAL,VT_COHERE_UNSUPPORTED);
#endif
        m->admit(VT_COHERE_MEM_METADATA,4*ggml_tensor_overhead());
        auto cal=std::make_unique<vt_cohere_calibration>(m);cal->session.diagnostic_policy=VT_COHERE_CLEAN;
        cal->graph=std::make_unique<cohere::Graph>(cal->session);
        auto &g=*cal->graph;
        auto weight=ggml_new_tensor_2d(cal->weight_context,GGML_TYPE_F16,768,2304);
        m->admit(VT_COHERE_MEM_WEIGHTS,m->buffer_request(ggml_nbytes(weight),1));
        cal->weight_buffer.ptr=ggml_backend_alloc_ctx_tensors(cal->weight_context,m->backend);
        cohere::require(cal->weight_buffer.ptr,VT_COHERE_MEMORY);
        ggml_backend_buffer_set_usage(cal->weight_buffer.ptr,GGML_BACKEND_BUFFER_USAGE_WEIGHTS);
        m->admit(VT_COHERE_MEM_HOST,768u*2304*2+768u*158*4+2304u*158*4);
        std::vector<ggml_fp16_t> weights(768*2304);std::vector<float> input(768*158);
        uint32_t bits=0x6d2b79f5u;
        auto value=[&] {bits^=bits<<13;bits^=bits>>17;bits^=bits<<5;return float(int(bits&1023)-512)/1024.f;};
        for(auto &x:weights)x=ggml_fp32_to_fp16(value());
        for(auto &x:input)x=value();
        cal->input_hash=digest(input.data(),input.size()*4);cal->weight_hash=digest(weights.data(),weights.size()*2);
        ggml_backend_tensor_set(weight,weights.data(),0,weights.size()*2);
        auto x=g.f32({768,158},input);ggml_set_output(x);cal->output=ggml_mul_mat(g.ctx,weight,x);
        cohere::require(ggml_prec_set_acc(cal->output,GGML_PREC_F32),VT_COHERE_UNSUPPORTED);
        for(int i=0;i<3;++i)g.run({cal->output});
        cohere::require(completed_ok(*m),VT_COHERE_COMPUTE);
        cal->readback=g.read(cal->output);cal->output_hash=digest(cal->readback.data(),cal->readback.size()*4);
        *out=cal.release();
    });
}
extern "C" int32_t vt_cohere_calibration_run(vt_cohere_calibration *p,uint32_t repeats,vt_cohere_calibration_sample *out) {
    return boundary([&] {
        cohere::require(p&&out&&out->struct_size==sizeof(*out)&&out->version==1&&repeats>0&&repeats<=100000);
        std::lock_guard<std::mutex> lock(p->model->mutex);
        cohere::require(completed_ok(*p->model),VT_COHERE_COMPUTE);
        const auto ns=cohere::calibration_compute(repeats,
            [&]{return ggml_backend_graph_compute(p->model->backend,p->graph->graph);},
            [&]{return completed_ok(*p->model);});
        ggml_backend_tensor_get(p->output,p->readback.data(),0,p->readback.size()*4);
        for(float value:p->readback){uint32_t bits;std::memcpy(&bits,&value,4);cohere::require((bits&0x7f800000u)!=0x7f800000u,VT_COHERE_COMPUTE);}
        const auto actual=digest(p->readback.data(),p->readback.size()*4);cohere::require(actual==p->output_hash,VT_COHERE_COMPUTE);
        ++p->validations;
        vt_cohere_calibration_sample result{sizeof(result),1,repeats,0,uint64_t(ns),p->input_hash,p->weight_hash,actual,
            uint64_t(repeats)*768*2304*158,p->validations};
        *out=result;
    });
}
extern "C" void vt_cohere_calibration_free(vt_cohere_calibration *p) {
    if(!p)return;
    auto m=p->model;std::lock_guard<std::mutex> lock(m->mutex);delete p;
}
