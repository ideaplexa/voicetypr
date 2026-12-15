#include "internal.h"
#include "ggml-metal-profile.h"
#include "ggml-metal.h"
#include <cstring>
#include <cmath>
#include <cstdlib>
#include <chrono>
#include "calibration.h"
#include <thread>
#include <atomic>

struct vt_cohere_conditioning {
    std::shared_ptr<cohere::Model> model;
    cohere::Session session;
    cohere::Context weights;
    cohere::Buffer buffer;
    std::unique_ptr<cohere::Graph> graph;
    cohere::Tensor output=nullptr;
    std::vector<uint8_t> expected;
    uint64_t input_hash=0,weight_hash=0,output_hash=0;
    explicit vt_cohere_conditioning(std::shared_ptr<cohere::Model> m):model(std::move(m)),session(model),weights(4*ggml_tensor_overhead()) {}
};
namespace {
uint64_t hash_bytes(const void *p,size_t n) {uint64_t h=14695981039346656037ull;auto b=static_cast<const uint8_t *>(p);for(size_t i=0;i<n;++i){h^=b[i];h*=1099511628211ull;}return h;}
template<class F> int32_t boundary(F f) {try {f();return 0;}catch(const cohere::Failure&e){return e.code;}catch(...){return VT_COHERE_COMPUTE;}}
}
extern "C" int32_t vt_cohere_conditioning_create(vt_cohere_model *p,vt_cohere_conditioning **out) {
    if(out)*out=nullptr;
    return boundary([&] {
        cohere::require(p&&out);auto m=p->value;std::lock_guard<std::mutex>lock(m->mutex);
        cohere::require(m->o.backend==VT_COHERE_METAL&&m->calibration_baseline_policy&&
            std::getenv("GGML_METAL_TENSOR_DISABLE")&&!std::getenv("GGML_METAL_TENSOR_ENABLE"),VT_COHERE_UNSUPPORTED);
        auto c=std::make_unique<vt_cohere_conditioning>(m);c->session.diagnostic_policy=VT_COHERE_CLEAN;
        c->graph=std::make_unique<cohere::Graph>(c->session);auto &g=*c->graph;
        auto w=ggml_new_tensor_2d(c->weights,GGML_TYPE_F16,768,2304);
        c->buffer.ptr=ggml_backend_alloc_ctx_tensors(c->weights,m->backend);cohere::require(c->buffer.ptr,VT_COHERE_MEMORY);
        ggml_backend_buffer_set_usage(c->buffer.ptr,GGML_BACKEND_BUFFER_USAGE_WEIGHTS);
        std::vector<ggml_fp16_t> weight(768*2304);std::vector<float> input(768*158);uint32_t bits=0x6d2b79f5u;
        auto value=[&]{bits^=bits<<13;bits^=bits>>17;bits^=bits<<5;return float(int(bits&1023)-512)/1024.f;};
        for(auto &v:weight)v=ggml_fp32_to_fp16(value());for(auto &v:input)v=value();
        c->input_hash=hash_bytes(input.data(),input.size()*4);c->weight_hash=hash_bytes(weight.data(),weight.size()*2);
        ggml_backend_tensor_set(w,weight.data(),0,weight.size()*2);
        auto x=g.f32({768,158},input);ggml_set_output(x);c->output=ggml_mul_mat(g.ctx,w,x);
        cohere::require(ggml_prec_set_acc(c->output,GGML_PREC_F32),VT_COHERE_UNSUPPORTED);
        g.run({c->output});auto result=g.read(c->output);c->expected.resize(result.size()*4);
        std::memcpy(c->expected.data(),result.data(),c->expected.size());c->output_hash=hash_bytes(c->expected.data(),c->expected.size());
        cohere::require(ggml_backend_metal_cohere_completed_ok(m->backend),VT_COHERE_COMPUTE);
        *out=c.release();
    });
}
extern "C" int32_t vt_cohere_conditioning_arm(vt_cohere_conditioning *c,uint32_t repeats) {
    return boundary([&]{cohere::require(c&&repeats<=2048);std::lock_guard<std::mutex>lock(c->model->mutex);
        cohere::require(ggml_backend_metal_condition_arm(c->model->backend,c->graph->graph,repeats),VT_COHERE_STATE);});
}
extern "C" int32_t vt_cohere_conditioning_read(vt_cohere_conditioning *c,ggml_metal_condition_stats *out,uint64_t *hashes) {
    return boundary([&]{cohere::require(c&&out&&hashes);std::lock_guard<std::mutex>lock(c->model->mutex);
        cohere::require(ggml_backend_metal_condition_read(c->model->backend,out)&&!out->errors&&ggml_backend_metal_cohere_completed_ok(c->model->backend),VT_COHERE_COMPUTE);
        std::vector<uint8_t> result(c->expected.size());ggml_backend_tensor_get(c->output,result.data(),0,result.size());
        cohere::require(result==c->expected,VT_COHERE_COMPUTE);
        hashes[0]=c->input_hash;hashes[1]=c->weight_hash;hashes[2]=c->output_hash;
    });
}
extern "C" void vt_cohere_conditioning_free(vt_cohere_conditioning *c) {
    if(c){auto m=c->model;std::lock_guard<std::mutex>lock(m->mutex);ggml_backend_synchronize(m->backend);
        ggml_backend_metal_condition_arm(m->backend,c->graph->graph,UINT32_MAX);delete c;}
}
extern "C" int32_t vt_cohere_conditioning_clock(vt_cohere_conditioning *c,ggml_metal_condition_clock *out) {
    return boundary([&]{cohere::require(c&&out);std::lock_guard<std::mutex>lock(c->model->mutex);
        cohere::require(ggml_backend_metal_condition_clock(c->model->backend,out),VT_COHERE_STATE);});
}
static int32_t conditioning_sync(vt_cohere_conditioning *c,uint32_t repeats,vt_cohere_calibration_sample *out,bool qualification) {
    return boundary([&] {
        cohere::require(c&&out&&out->struct_size==sizeof(*out)&&out->version==1&&repeats>0&&repeats<=(qualification?16384u:2048u));
        std::lock_guard<std::mutex>lock(c->model->mutex);
        cohere::require(!c->model->cb_profile&&ggml_backend_metal_cohere_completed_ok(c->model->backend),VT_COHERE_STATE);
        const auto start=std::chrono::steady_clock::now();uint64_t elapsed=0;
        for(uint32_t i=0;i<repeats;++i) {
            cohere::require(ggml_backend_graph_compute(c->model->backend,c->graph->graph)==GGML_STATUS_SUCCESS&&
                ggml_backend_metal_cohere_completed_ok(c->model->backend),VT_COHERE_COMPUTE);
            elapsed=uint64_t(std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now()-start).count());
            cohere::require(elapsed<=(qualification?2000000000ull:500000000ull),VT_COHERE_LIMIT);
        }
        std::vector<uint8_t> result(c->expected.size());ggml_backend_tensor_get(c->output,result.data(),0,result.size());
        cohere::require(result==c->expected,VT_COHERE_COMPUTE);
        vt_cohere_calibration_sample sample{sizeof(sample),1,repeats,0,elapsed,c->input_hash,c->weight_hash,c->output_hash,
            uint64_t(repeats)*768*2304*158,1};
        *out=sample;
    });
}
extern "C" int32_t vt_cohere_conditioning_sync(vt_cohere_conditioning *c,uint32_t repeats,vt_cohere_calibration_sample *out) {
    return conditioning_sync(c,repeats,out,false);
}
extern "C" int32_t vt_cohere_conditioning_qualification(vt_cohere_conditioning *c,uint32_t repeats,vt_cohere_calibration_sample *out) {
    return conditioning_sync(c,repeats,out,true);
}
struct vt_cohere_conditioning_worker {
    std::shared_ptr<cohere::Model> model;
    vt_cohere_conditioning *conditioning=nullptr;
    std::thread thread;
    std::atomic<bool> stop{false};
    uint64_t elapsed_ns=0,submissions=0,buffer_bytes=0;
    int32_t status=0;
    bool running=false;
    ~vt_cohere_conditioning_worker(){stop.store(true);if(thread.joinable())thread.join();vt_cohere_conditioning_free(conditioning);}
};
typedef struct {uint32_t size,version,status,reserved;uint64_t elapsed_ns,submissions,buffer_bytes,output_hash;} vt_cohere_conditioning_worker_stats;
static_assert(sizeof(vt_cohere_conditioning_worker_stats)==48,"worker stats ABI");
extern "C" int32_t vt_cohere_conditioning_worker_create(vt_cohere_model *p,vt_cohere_conditioning_worker **out) {
    if(out)*out=nullptr;
    return boundary([&] {
        cohere::require(p&&out);std::lock_guard<std::mutex>lock(p->value->mutex);
        cohere::require(p->value->o.backend==VT_COHERE_METAL&&p->value->calibration_baseline_policy,VT_COHERE_UNSUPPORTED);
        p->value->admit(VT_COHERE_MEM_HOST,10u*1024*1024);p->value->admit(VT_COHERE_MEM_ARENA,10u*1024*1024);p->value->admit(VT_COHERE_MEM_METADATA,1024u*1024);
        auto worker=std::make_unique<vt_cohere_conditioning_worker>();worker->model=std::make_shared<cohere::Model>();
        auto &m=*worker->model;m.c=p->value->c;m.o=p->value->o;m.calibration_baseline_policy=true;
        m.ctx=std::make_unique<cohere::Context>(4*ggml_tensor_overhead());m.backend=ggml_backend_metal_init();
        cohere::require(m.backend&&ggml_backend_metal_owned_queue(m.backend),VT_COHERE_MEMORY);
        vt_cohere_model handle{worker->model};cohere::require(vt_cohere_conditioning_create(&handle,&worker->conditioning)==0,VT_COHERE_COMPUTE);
        worker->buffer_bytes=ggml_backend_buffer_get_size(worker->conditioning->buffer.ptr)+
            ggml_gallocr_get_buffer_size(worker->conditioning->graph->allocator,0);
        cohere::require(worker->buffer_bytes<=10u*1024*1024,VT_COHERE_LIMIT);
        *out=worker.release();
    });
}
extern "C" int32_t vt_cohere_conditioning_worker_start(vt_cohere_conditioning_worker *p,uint32_t max_ms) {
    return boundary([&] {
        cohere::require(p&&!p->running&&max_ms>=1&&max_ms<=2000,VT_COHERE_STATE);
        p->stop.store(false);p->elapsed_ns=0;p->submissions=0;p->status=0;
        p->thread=std::thread([p,max_ms] {
            p->status=boundary([&] {
                const auto start=std::chrono::steady_clock::now();auto *c=p->conditioning;
                while(!p->stop.load(std::memory_order_acquire)) {
                    cohere::require(ggml_backend_graph_compute(c->model->backend,c->graph->graph)==GGML_STATUS_SUCCESS&&
                        ggml_backend_metal_cohere_completed_ok(c->model->backend),VT_COHERE_COMPUTE);
                    ++p->submissions;
                    p->elapsed_ns=uint64_t(std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now()-start).count());
                    if(p->elapsed_ns>=uint64_t(max_ms)*1000000)break;
                }
                std::vector<uint8_t> result(c->expected.size());ggml_backend_tensor_get(c->output,result.data(),0,result.size());
                cohere::require(result==c->expected,VT_COHERE_COMPUTE);
            });
        });p->running=true;
    });
}
extern "C" int32_t vt_cohere_conditioning_worker_stop(vt_cohere_conditioning_worker *p,vt_cohere_conditioning_worker_stats *out) {
    return boundary([&] {
        cohere::require(p&&out&&out->size==sizeof(*out)&&out->version==1&&p->running,VT_COHERE_STATE);
        p->stop.store(true,std::memory_order_release);if(p->thread.joinable())p->thread.join();p->running=false;
        vt_cohere_conditioning_worker_stats result{sizeof(result),1,uint32_t(p->status),0,p->elapsed_ns,p->submissions,p->buffer_bytes,p->conditioning->output_hash};*out=result;
        cohere::require(p->status==0,VT_COHERE_COMPUTE);
    });
}
extern "C" void vt_cohere_conditioning_worker_free(vt_cohere_conditioning_worker *p) {delete p;}
