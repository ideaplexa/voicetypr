#pragma once

#include "cohere.h"
#include "diagnostics.h"
#include "host.h"
#ifdef GGML_METAL_CB_PROFILE
#include "ggml-metal-position.h"
#endif
#include "ggml.h"
#include "ggml-alloc.h"
#include "ggml-backend.h"
#include <atomic>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <vector>

namespace cohere {
using Tensor = ggml_tensor *;

struct Failure { int32_t code; };
inline void require(bool condition, int32_t code = VT_COHERE_INVALID) {
    if (!condition) throw Failure{code};
}

struct Context {
    ggml_context * ptr = nullptr;
    explicit Context(size_t bytes);
    ~Context();
    Context(const Context &) = delete;
    Context & operator=(const Context &) = delete;
    operator ggml_context *() const { return ptr; }
};

struct Buffer {
    ggml_backend_buffer_t ptr = nullptr;
    ~Buffer();
    void clear();
};

struct Spec {
    std::vector<uint64_t> shape;
    bool matrix;
};
std::map<std::string, Spec> schema(const vt_cohere_config &);
bool nano_aux_profile(const vt_cohere_config &);
void auxiliary_schema(std::map<std::string, Spec> &, const vt_cohere_config &);
void validate_aux_payload(ggml_type, const void *, size_t);
std::string original_name(std::string);
void validate_config(const vt_cohere_config &, const vt_cohere_options &);
ggml_type dtype(uint32_t);

struct Model {
    vt_cohere_config c;
    vt_cohere_options o;
    ggml_backend_t backend = nullptr;
    bool calibration_baseline_policy=false;
    std::unique_ptr<Context> ctx;
    Buffer weights;
    std::map<std::string, Tensor> tensors;
    std::mutex mutex;
    uint64_t weight_bytes = 0, weight_payload = 0, upload_staging = 0, cpu_work = 0;
    uint32_t experiment_sessions = 0;
#ifdef GGML_METAL_CB_PROFILE
    bool cb_profile = false;
    bool position_tracking=false;
    uint32_t position_mode=0;
    bool encoder_one_cb=false;
    bool decoder_one_cb=false;
#endif
    vt_cohere_runtime_hooks hooks{};
    void admit(uint32_t, uint64_t bytes) const;
    uint64_t buffer_request(uint64_t bytes, size_t max_buffers) const;
    ~Model();
    Tensor at(const std::string & name) const;
};

struct Event {
    const Model & m; uint32_t stage; bool complete=false, enabled=true;
    Event(const Model &, uint32_t, bool enabled=true);
    ~Event();
    void finish();
};

struct Cache {
    Tensor self_k = nullptr, self_v = nullptr;
    Tensor cross_k = nullptr, cross_v = nullptr;
};

struct VerifyEntry;
struct Session {
    std::shared_ptr<Model> model;
    std::atomic<bool> cancelled{false};
    // A second, caller-owned cancel word (vt_nano sets it for CPU takes).
    const uint32_t *cancel_word = nullptr;
    std::unique_ptr<Context> cache_ctx;
    Buffer cache_buffer;
    std::unique_ptr<Context> self_ctx;
    Buffer self_buffer;
    uint32_t self_capacity = 0;
    std::vector<Cache> cache;
    uint32_t frames = 0, position = 0;
    bool ready = false, failed = false;
    uint64_t scratch_bytes = 0, largest_dequant = 0;
    vt_cohere_observe_fn observer = nullptr;
    void * observer_user = nullptr;
    vt_cohere_probe_sample ledger{};
    vt_cohere_arena_fn arena_observer = nullptr;
    size_t os_page_bytes = 0;
    bool experiment = false;
    uint32_t diagnostic_policy = VT_COHERE_RESIDENCY;
#ifdef GGML_METAL_CB_PROFILE
    uint32_t profile_phase=0, profile_layer=64;
    bool pipeline_validate_checkpoints=false;
    uint32_t encoder_layout=0;
    uint32_t decoder_partition=0;
    bool decoder_partition_capture=false;
    std::vector<std::vector<float>> decoder_partition_sites;
    bool encoder_layout_capture=false;
    std::vector<std::vector<float>> encoder_layout_sites;
#endif
    uint32_t decoder_execution = VT_COHERE_DECODER_REFERENCE;
    uint32_t subsampler_execution = VT_COHERE_SUBSAMPLER_REFERENCE;
    uint32_t depthwise_execution = VT_COHERE_DEPTHWISE_REFERENCE;
    uint32_t frontend_layout = VT_COHERE_FRONTEND_REFERENCE;
    uint32_t encoder_execution = VT_COHERE_ENCODER_REFERENCE;
    vt_cohere_encoder_stats encoder_stats{};
    std::vector<std::vector<float>> encoder_checkpoints;
    std::unique_ptr<Context> ctc_ctx;
    Buffer ctc_buffer;
    Tensor ctc_w=nullptr,ctc_b=nullptr;
    std::vector<int32_t> ctc_frames,ctc_topi;
    std::vector<float> ctc_topv,ctc_blank;
    uint32_t ctc_mode=1;
    uint32_t greedy_policy=VT_COHERE_GREEDY_OFF,greedy_generated=0,greedy_limit=0,greedy_eos=0;
    int32_t greedy_pending=0;
    uint64_t greedy_generation=0;
    bool greedy_active=false,greedy_terminal=false;
    vt_cohere_greedy_stats greedy_stats{};
    vt_cohere_profile profile{};
    uint64_t weight_touch_runs=0, arena_touch_runs=0;
    std::vector<std::shared_ptr<VerifyEntry>> verify_cache;
    uint64_t cache_bytes() const;
    void sample(uint64_t arena = 0, uint64_t metadata = 0, uint64_t host = 0, uint64_t extra_cache = 0) const;
    explicit Session(std::shared_ptr<Model> m) : model(std::move(m)) {}
    void clear();
    void check() const;
};

uint64_t profile_now();
struct ProfileSpan {
    Session & s; uint32_t bucket; uint64_t start=0, bytes=0;
    ProfileSpan(Session &,uint32_t,uint64_t bytes=0);
    ~ProfileSpan();
};

struct Graph {
    Session & s;
    Model & m;
    uint64_t build_start=0;
    Context ctx;
    ggml_cgraph * graph;
    ggml_gallocr_t allocator = nullptr;
#ifdef GGML_METAL_CB_PROFILE
    std::vector<ggml_metal_position_tag> position_tags;
    uint32_t position_layer=UINT32_MAX,position_decision=0,position_projection=0;
    bool position_encoder=false;
    bool resident_encoder_graph=false;
    bool greedy_decoder_graph=false;
    std::vector<Tensor> decoder_partition_sites;
    std::vector<Tensor> encoder_layout_sites;
    std::vector<ggml_metal_class_tag> class_tags;
    std::map<Tensor,uint32_t> class_kinds;
    Tensor class_cursor=nullptr;
    void class_mark(uint32_t,uint32_t);
    void position_tag(Tensor,uint32_t,uint32_t,uint32_t);
#endif
    void sample(size_t readback = 0) const;
    void touch_arena();
    std::vector<std::pair<Tensor, std::vector<uint8_t>>> inputs;
    explicit Graph(Session &,size_t capacity=4096);
    void rerun();
    ~Graph();
    Tensor input(ggml_type, const std::vector<int64_t> &, const void *, size_t, size_t zero_tail = 0);
    Tensor f32(const std::vector<int64_t> &, const std::vector<float> &);
    Tensor weight(const std::string &, bool matrix = false);
    Tensor linear(Tensor, const std::string &, bool bias = false);
    std::vector<Tensor> decoder_group(Tensor,const std::vector<std::string> &);
    Tensor decoder_residual(Tensor,Tensor,const std::string &);
    std::vector<Tensor> decoder_heads(Tensor,Tensor,const std::string &,uint32_t);
    Tensor norm(Tensor, const std::string &, float);
    Tensor ffn(Tensor, const std::string &, bool);
    Tensor head_norm(Tensor, const std::string &, uint32_t, uint32_t, float);
    Tensor rope(Tensor, uint32_t start);
    Tensor attention(Tensor, Tensor, Tensor);
    Tensor conv2d(Tensor, const std::string &, int stride, bool depthwise);
    Tensor depthwise_tiled(Tensor, const std::string &, int64_t first_width = 0, uint32_t first_valid = 0);
    Tensor first_subsample_pair(Tensor, uint32_t valid);
    Tensor first_channel_activation(Tensor, int64_t width, uint32_t valid);
    Tensor channel_depthwise(Tensor, const std::string &);
    Tensor encoder_layer(Tensor, uint32_t);
    Tensor decoder_layer(Tensor, uint32_t,uint32_t position);
    Tensor decoder_layer(Tensor x,uint32_t i) {return decoder_layer(x,i,s.position);}
#ifdef GGML_METAL_CB_PROFILE
    Tensor verifier_layer(Tensor, uint32_t, uint32_t position);
    Tensor rows_attention(Tensor q,Tensor k,Tensor v,bool causal,Tensor dyn=nullptr,uint32_t tmin=0);
    Tensor verifier_chain_layer(Tensor,uint32_t,Tensor positions,Tensor tfirst,uint32_t tmin,uint32_t span);
    bool verifier_v2=false;
#endif
    Tensor subsample(Tensor, uint32_t valid);
    void expand(Tensor);
    void run(const std::vector<Tensor> &);
    std::vector<float> read(Tensor);
};

void encode(Session &, const float *, uint32_t, uint32_t, float *, float *);
void encode_resident(Session &,const float *,uint32_t,uint32_t,float *,float *);
void load_ctc_head(Session &,const char *,const char *);
void allocate_cache(Session &);
Tensor finite_status(Graph &,Tensor);
Tensor greedy_top2(Graph &,Tensor);
void greedy_chunk(Session &,uint64_t,const int32_t *,uint32_t,uint32_t,uint32_t,uint32_t,vt_cohere_greedy_chunk &);
#ifdef GGML_METAL_CB_PROFILE
void verify_positions(Session &,const int32_t *,uint32_t,uint32_t,int32_t (*)[4],bool v2=false);
void verify_cached(Session &,const int32_t *tokens,uint32_t count,int32_t (*raw)[4]);
void verify_chain(Session &,int32_t anchor,const int32_t *guesses,uint32_t n_guess,const uint32_t *ks,uint32_t passes,int32_t (*records)[4],int32_t (*states)[8]);
#endif
void decode(Session &, int32_t, float *);
void probe(Session &, uint32_t cycles);
void grow_self_cache(Session &);
struct PageTouch { uint64_t pages = 0, reads = 0, checksum = 0; };
PageTouch touch_pages(const void *, size_t bytes, size_t page_bytes);
}

struct vt_cohere_model { std::shared_ptr<cohere::Model> value; };
struct vt_cohere_session { cohere::Session value; };
