#include "internal.h"
#ifdef GGML_METAL_CB_PROFILE
#include "ggml-impl.h"
#endif
#include "ggml-cpu.h"
#include <algorithm>
#include <cmath>
#include <cstring>
#include <numeric>
#include <set>
#include <chrono>

#ifdef GGML_METAL_CB_PROFILE
#define CB_TAG(s,p,l) do {(s).profile_phase=(p);(s).profile_layer=(l);} while(0)
#else
#define CB_TAG(s,p,l) do {} while(0)
#endif
namespace cohere {
uint64_t profile_now() {
    return uint64_t(std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now().time_since_epoch()).count());
}
ProfileSpan::ProfileSpan(Session &session,uint32_t kind,uint64_t count):s(session),bucket(kind),bytes(count) {
    if(s.diagnostic_policy==VT_COHERE_PROFILE)start=profile_now();
}
ProfileSpan::~ProfileSpan() {
    if(!start)return;
    ++s.profile.calls[bucket];s.profile.nanoseconds[bucket]+=profile_now()-start;s.profile.bytes[bucket]+=bytes;
}
static size_t graph_context_bytes(Model & m,size_t capacity) {
    require(capacity>=4096 && capacity<=65536,VT_COHERE_LIMIT);
    const auto bytes=2*capacity*ggml_tensor_overhead()+ggml_graph_overhead_custom(capacity,false);
    m.admit(VT_COHERE_MEM_METADATA,bytes);
    return bytes;
}
static Tensor matmul(ggml_context * c, Tensor w, Tensor x) {
    auto y = ggml_mul_mat(c, w, x);
    require(ggml_prec_set_acc(y, GGML_PREC_F32), VT_COHERE_UNSUPPORTED);
    return y;
}

Graph::Graph(Session & session,size_t capacity)
    : s(session), m(*session.model),
      build_start(s.diagnostic_policy==VT_COHERE_PROFILE?profile_now():0),
      ctx(graph_context_bytes(m,capacity)) {
    s.check();
    graph = ggml_new_graph_custom(ctx, capacity, false);
    allocator = ggml_gallocr_new(ggml_backend_get_default_buffer_type(m.backend));
    require(allocator != nullptr, VT_COHERE_MEMORY);
}
Graph::~Graph() {
    ProfileSpan timing(s,VT_COHERE_PROFILE_DESTROY);
    if (allocator) ggml_gallocr_free(allocator);
    inputs.clear();
    if(ctx.ptr){ggml_free(ctx.ptr);ctx.ptr=nullptr;}
}

uint64_t Session::cache_bytes() const {
    return (cache_buffer.ptr ? ggml_backend_buffer_get_size(cache_buffer.ptr) : 0) +
           (self_buffer.ptr ? ggml_backend_buffer_get_size(self_buffer.ptr) : 0);
}
void Session::sample(uint64_t arena, uint64_t metadata, uint64_t host, uint64_t extra_cache) const {
    if (!observer) return;
    auto sample = ledger;
    sample.cache_bank = cache_bytes() + extra_cache;
    sample.graph_arena = arena;
    sample.graph_metadata = metadata + ggml_get_mem_size(*model->ctx) +
                            (cache_ctx ? ggml_get_mem_size(*cache_ctx) : 0) +
                            (self_ctx ? ggml_get_mem_size(*self_ctx) : 0);
    sample.host_data += host + model->cpu_work;
    observer(observer_user, &sample);
}
void Graph::sample(size_t readback) const {
    if (!s.observer) return;
    for (const auto & input : inputs) readback += input.second.capacity();
    s.sample(ggml_gallocr_get_buffer_size(allocator, 0), ggml_get_mem_size(ctx), readback);
}

PageTouch touch_pages(const void * data, size_t bytes, size_t page_bytes) {
    require(data && bytes && page_bytes && (page_bytes & (page_bytes-1)) == 0);
    const auto * p = static_cast<const volatile uint8_t *>(data);
    volatile uint64_t sink = p[0];
    PageTouch result{1,1,0};
    size_t last = 0;
    size_t next = page_bytes - (reinterpret_cast<uintptr_t>(data) & (page_bytes-1));
    while (next < bytes) {
        sink += p[next];
        ++result.pages;
        ++result.reads;
        last = next;
        if (bytes-next <= page_bytes) break;
        next += page_bytes;
    }
    if (last != bytes-1) {
        sink += p[bytes-1];
        ++result.reads;
    }
    result.checksum = sink;
    return result;
}

void Graph::touch_arena() {
    if (!s.arena_observer) return;
    ++s.arena_touch_runs;
    std::set<ggml_backend_buffer_t> excluded, buffers;
    for (const auto & item : m.tensors) excluded.insert(item.second->buffer);
    for (const auto & cache : s.cache)
        for (auto t : {cache.self_k, cache.self_v, cache.cross_k, cache.cross_v})
            if (t) excluded.insert(t->buffer);
    for (auto t = ggml_get_first_tensor(ctx); t; t = ggml_get_next_tensor(ctx, t))
        if (t->buffer && !excluded.count(t->buffer)) buffers.insert(t->buffer);
    struct Span { const void * base; size_t bytes; PageTouch touched; };
    std::vector<Span> spans;
    uint64_t capacity = 0;
    const auto buft = ggml_backend_get_default_buffer_type(m.backend);
    for (auto buffer : buffers) {
        require(ggml_backend_buffer_get_type(buffer) == buft, VT_COHERE_UNSUPPORTED);
        if (m.o.backend == VT_COHERE_CPU)
            require(ggml_backend_buffer_is_host(buffer), VT_COHERE_UNSUPPORTED);
        else
            require(std::strcmp(ggml_backend_buft_name(buft), "MTL0") == 0, VT_COHERE_UNSUPPORTED);
        auto base = ggml_backend_buffer_get_base(buffer);
        auto bytes = ggml_backend_buffer_get_size(buffer);
        require(base && bytes, VT_COHERE_STATE);
        const auto start = reinterpret_cast<uintptr_t>(base);
        require(start <= UINTPTR_MAX-bytes, VT_COHERE_LIMIT);
        for (const auto & span : spans) {
            const auto prior = reinterpret_cast<uintptr_t>(span.base);
            require(start >= prior+span.bytes || prior >= start+bytes, VT_COHERE_STATE);
        }
        require(capacity <= UINT64_MAX-bytes, VT_COHERE_LIMIT);
        capacity += bytes;
        spans.push_back({base, bytes, {}});
    }
    require(capacity == ggml_gallocr_get_buffer_size(allocator, 0), VT_COHERE_STATE);
    s.ledger.reserved = 1;
    sample();
    for (const auto & span : spans)
        s.arena_observer(s.observer_user, span.base, span.bytes, 1, 0, 0);
    for (auto & span : spans) span.touched = touch_pages(span.base, span.bytes, s.os_page_bytes);
    s.ledger.reserved = 2;
    sample();
    for (const auto & span : spans)
        s.arena_observer(s.observer_user, span.base, span.bytes, 2, span.touched.pages, span.touched.reads);
    s.ledger.reserved = 0;
}
Tensor Graph::input(ggml_type type, const std::vector<int64_t> & dims,
                    const void * data, size_t bytes, size_t zero_tail) {
    ProfileSpan timing(s,VT_COHERE_PROFILE_INPUT,bytes);
    auto t = ggml_new_tensor(ctx, type, int(dims.size()), dims.data());
    require(ggml_nbytes(t) == bytes && zero_tail <= bytes);
    ggml_set_input(t);
    m.admit(VT_COHERE_MEM_HOST,bytes);
    inputs.emplace_back(t, std::vector<uint8_t>(bytes));
    std::memcpy(inputs.back().second.data(), data, bytes-zero_tail);
    return t;
}
Tensor Graph::f32(const std::vector<int64_t> & dims, const std::vector<float> & values) {
    return input(GGML_TYPE_F32, dims, values.data(), values.size()*sizeof(float));
}
Tensor Graph::weight(const std::string & name, bool matrix) {
    auto t = m.at(name);
    if (((matrix && ggml_is_quantized(t->type)) || t->type == GGML_TYPE_BF16) &&
        m.o.quant_mode == VT_COHERE_DEQUANT_F32) {
        const uint64_t bytes = uint64_t(ggml_nelements(t))*sizeof(float);
        require(bytes <= m.o.max_dequant_tensor_bytes, VT_COHERE_LIMIT);
        s.largest_dequant = std::max(s.largest_dequant, bytes);
        return ggml_cast(ctx, t, GGML_TYPE_F32);
    }
    return t;
}
Tensor Graph::linear(Tensor x, const std::string & name, bool bias) {
    auto w = weight(name + ".weight", true);
    if (w->ne[0] == 1 && w->ne[2] > 1) {
        w = ggml_reshape_2d(ctx, w, w->ne[1], w->ne[2]);
    }
    auto y = matmul(ctx, w, x);
#ifdef GGML_METAL_CB_PROFILE
    if(m.position_tracking&&m.position_mode>=2)class_kinds[y]=name.find("feed_forward")!=std::string::npos?1:name.find("self_attn")!=std::string::npos?2:name.find("pointwise_conv")!=std::string::npos?6:0;
    if(m.position_tracking&&m.position_mode<2) {
        if(position_decision==1||position_decision==10||position_decision==30)position_tag(y,2,0,++position_projection);
        else if(position_encoder&&(position_layer==0||position_layer==6||position_layer==12||position_layer==18||position_layer==23)) {
            uint32_t block=name.find(".feed_forward1.")!=std::string::npos?1:name.find(".feed_forward2.")!=std::string::npos?2:0;
            if(block) {uint32_t projection=name.find(".gate_proj")!=std::string::npos?1:name.find(".up_proj")!=std::string::npos?2:3;position_tag(y,1,block,projection);}
        }
    }
#endif
    return bias ? ggml_add(ctx, y, weight(name + ".bias")) : y;
}
#ifdef GGML_METAL_CB_PROFILE
void Graph::position_tag(Tensor value,uint32_t domain,uint32_t block,uint32_t projection) {
    position_tags.push_back({value,domain,position_layer,block,projection,position_decision});
}
void Graph::class_mark(uint32_t layer,uint32_t region) {
    if(!m.position_tracking||m.position_mode<2)return;
    for(auto t=class_cursor?ggml_get_next_tensor(ctx,class_cursor):ggml_get_first_tensor(ctx);t;t=ggml_get_next_tensor(ctx,t)) {
        class_cursor=t;
        if(ggml_op_is_empty(t->op)||ggml_is_empty(t))continue;
        uint32_t kind=8;
        if(t->op==GGML_OP_MUL_MAT)kind=region==3?2:region==4?7:0;
        else if(t->op==GGML_OP_ROPE)kind=5;
        else if(t->op==GGML_OP_CONT||t->op==GGML_OP_CPY)kind=9;
        else if(t->op==GGML_OP_IM2COL)kind=10;
        else if(t->op==GGML_OP_SOFT_MAX)kind=11;
        else if(t->op==GGML_OP_CUSTOM)kind=12;
        auto it=class_kinds.find(t);if(it!=class_kinds.end())kind=it->second;
        class_tags.push_back({t,layer,region,kind,layer==0?1u:0u});
    }
}
#endif
Tensor Graph::norm(Tensor x, const std::string & name, float eps) {
    require(x->type == GGML_TYPE_F32, VT_COHERE_COMPUTE);
    return ggml_mul(ctx, ggml_rms_norm(ctx, x, eps), weight(name + ".weight"));
}
std::vector<Tensor> Graph::decoder_group(Tensor x,const std::vector<std::string> &names) {
    std::vector<Tensor> out;
#ifdef GGML_METAL_CB_PROFILE
    if(s.decoder_partition) {
        const int64_t columns=x->ne[1];
        require(greedy_decoder_graph&&names.size()>=1&&names.size()<=3&&x->type==GGML_TYPE_F32&&x->ne[0]==1024&&columns>=1&&columns<=8&&ggml_nelements(x)==1024*columns&&ggml_is_contiguous(x),VT_COHERE_STATE);
        std::vector<Tensor> args{x};int64_t rows=0;
        for(const auto &name:names){auto w=weight(name+".weight",true);require(w->type==GGML_TYPE_Q4_K&&w->ne[0]==1024&&w->ne[2]==1&&w->ne[3]==1,VT_COHERE_UNSUPPORTED);args.push_back(w);rows+=w->ne[1];}
        auto packed=ggml_custom_4d(ctx,GGML_TYPE_F32,rows,columns,1,1,args.data(),int(args.size()),nullptr,1,const_cast<char *>("vt_cohere_decoder_group_v1"));
        size_t offset=0;for(size_t i=1;i<args.size();++i){out.push_back(ggml_view_2d(ctx,packed,args[i]->ne[1],columns,size_t(args[i]->ne[1])*4,offset*size_t(columns)));offset+=size_t(args[i]->ne[1])*4;}
    }else
#endif
    for(const auto &name:names)out.push_back(linear(x,name));
#ifdef GGML_METAL_CB_PROFILE
    if(s.decoder_partition_capture)for(auto value:out){ggml_set_output(value);if(value->view_src)ggml_set_output(value->view_src);decoder_partition_sites.push_back(value);}
#endif
    return out;
}
Tensor Graph::decoder_residual(Tensor x,Tensor residual,const std::string &name) {
    Tensor out;
#ifdef GGML_METAL_CB_PROFILE
    if(s.decoder_partition) {
        auto w=weight(name+".weight",true);
        const int64_t columns=x->ne[1];
        require(greedy_decoder_graph&&w->type==GGML_TYPE_Q4_K&&w->ne[1]==1024&&w->ne[2]==1&&w->ne[3]==1&&x->type==GGML_TYPE_F32&&columns>=1&&columns<=8&&x->ne[2]==1&&ggml_is_contiguous(x)&&
            residual->type==GGML_TYPE_F32&&ggml_nelements(residual)==1024*columns&&ggml_is_contiguous(residual),VT_COHERE_UNSUPPORTED);
        Tensor args[]={x,w,residual};out=ggml_custom_4d(ctx,GGML_TYPE_F32,1024,columns,1,1,args,3,nullptr,1,const_cast<char *>("vt_cohere_decoder_residual_v1"));
    }else
#endif
    out=ggml_add(ctx,residual,linear(x,name));
#ifdef GGML_METAL_CB_PROFILE
    if(s.decoder_partition_capture){ggml_set_output(out);decoder_partition_sites.push_back(out);}
#endif
    return out;
}
std::vector<Tensor> Graph::decoder_heads(Tensor q,Tensor k,const std::string &name,uint32_t position) {
    auto qn=head_norm(q,name+"q_norm",m.c.decoder_heads,m.c.decoder_head_dim,m.c.decoder_epsilon);
    auto kn=head_norm(k,name+"k_norm",m.c.decoder_kv_heads,m.c.decoder_head_dim,m.c.decoder_epsilon);
    Tensor qr,kr;
#ifdef GGML_METAL_CB_PROFILE
    if(s.decoder_partition==2) {
        require(greedy_decoder_graph&&q->type==GGML_TYPE_F32&&k->type==GGML_TYPE_F32&&ggml_nelements(q)==1024&&ggml_nelements(k)==512&&position<512,VT_COHERE_STATE);
        int32_t pos=int32_t(position);auto positions=input(GGML_TYPE_I32,{1},&pos,4);
        Tensor args[]={qn,kn,positions};
        auto packed=ggml_custom_4d(ctx,GGML_TYPE_F32,1536,1,1,1,args,3,nullptr,1,const_cast<char *>("vt_cohere_decoder_rope_v1"));
        qr=ggml_view_3d(ctx,packed,128,8,1,128*4,1024*4,0);kr=ggml_view_3d(ctx,packed,128,4,1,128*4,512*4,1024*4);
    }else
#endif
    {
        qr=rope(qn,position);kr=rope(kn,position);
    }
#ifdef GGML_METAL_CB_PROFILE
    if(s.decoder_partition_capture)for(auto value:{qn,kn,qr,kr}){ggml_set_output(value);if(value->view_src)ggml_set_output(value->view_src);decoder_partition_sites.push_back(value);}
#endif
    return {qr,kr};
}
Tensor Graph::ffn(Tensor x, const std::string & name, bool bias) {
    auto gate = ggml_silu(ctx, linear(x, name + ".gate_proj", bias));
    auto up = linear(x, name + ".up_proj", bias);
    return linear(ggml_mul(ctx, gate, up), name + ".down_proj", bias);
}
Tensor Graph::head_norm(Tensor x, const std::string & name, uint32_t heads,
                        uint32_t dim, float eps) {
    return norm(ggml_reshape_3d(ctx, x, dim, heads, x->ne[1]), name, eps);
}
Tensor Graph::rope(Tensor x, uint32_t start) {
    std::vector<int32_t> positions(size_t(x->ne[2]));
    std::iota(positions.begin(), positions.end(), int32_t(start));
    auto p = input(GGML_TYPE_I32, {x->ne[2]}, positions.data(), positions.size()*sizeof(int32_t));
    return ggml_rope_ext(ctx, x, p, nullptr, int(x->ne[0]), GGML_ROPE_TYPE_NEOX,
                         int(m.o.max_tokens), m.c.rope_theta, 1.0f, 0.0f, 1.0f, 0.0f, 0.0f);
}
Tensor Graph::attention(Tensor q, Tensor k, Tensor v) {
    const auto dim = q->ne[0], heads = q->ne[1], time = q->ne[2];
    q = ggml_permute(ctx, q, 0, 2, 1, 3);
    k = ggml_permute(ctx, k, 0, 2, 1, 3);
    auto scores = matmul(ctx, k, q);
#ifdef GGML_METAL_CB_PROFILE
    if(m.position_tracking&&m.position_mode>=2)class_kinds[scores]=3;
#endif
    scores = ggml_soft_max_ext(ctx, scores, nullptr, 1.0f/std::sqrt(float(dim)), 0.0f);
    v = ggml_cont(ctx, ggml_permute(ctx, v, 1, 2, 0, 3));
    auto out = matmul(ctx, v, scores);
#ifdef GGML_METAL_CB_PROFILE
    if(m.position_tracking&&m.position_mode>=2)class_kinds[out]=4;
#endif
    out = ggml_cont(ctx, ggml_permute(ctx, out, 0, 2, 1, 3));
    return ggml_reshape_2d(ctx, out, dim*heads, time);
}

Tensor Graph::conv2d(Tensor x, const std::string & name, int stride, bool depthwise) {
    auto w = weight(name + ".weight");
    if (s.depthwise_execution == VT_COHERE_DEPTHWISE_DIRECT && depthwise && stride == 2 &&
        w->ne[0] == 3 && w->ne[1] == 3 && x->type == GGML_TYPE_F32 &&
        (w->type == GGML_TYPE_F32 || w->type == GGML_TYPE_F16)) {
        auto y = ggml_conv_2d_dw_direct(ctx, w, x, 2, 2, 1, 1, 1, 1);
        auto b = weight(name + ".bias");
        return ggml_add(ctx, y, ggml_reshape_3d(ctx, b, 1, 1, b->ne[0]));
    }
    auto kernel = w;
    auto data = x;
    if (depthwise) {
        data = ggml_reshape_4d(ctx, x, x->ne[0], x->ne[1], 1, x->ne[2]);
    }
    Tensor col;
    if (s.subsampler_execution == VT_COHERE_SUBSAMPLER_POINTWISE && !depthwise &&
        stride == 1 && w->ne[0] == 1 && w->ne[1] == 1) {
        col = ggml_reshape_2d(ctx, x, x->ne[0]*x->ne[1], x->ne[2]);
        col = ggml_cont(ctx, ggml_transpose(ctx, col));
        col = ggml_reshape_3d(ctx, col, x->ne[2], x->ne[0], x->ne[1]);
    } else {
        col = ggml_im2col(ctx, kernel, data, stride, stride, int(w->ne[0]/2),
                         int(w->ne[1]/2), 1, 1, true, GGML_TYPE_F32);
    }
    if (s.observer && depthwise)
        s.ledger.depthwise_im2col = std::max(s.ledger.depthwise_im2col, uint64_t(ggml_nbytes(col)));
    Tensor y;
    if (depthwise) {
        auto weights = ggml_reshape_3d(ctx, w, w->ne[0]*w->ne[1], 1, w->ne[3]);
        auto columns = ggml_reshape_3d(ctx, col, col->ne[0], col->ne[1]*col->ne[2], x->ne[2]);
        y = matmul(ctx, weights, columns);
    } else {
        auto weights = ggml_reshape_2d(ctx, w, w->ne[0]*w->ne[1]*w->ne[2], w->ne[3]);
        auto columns = ggml_reshape_2d(ctx, col, col->ne[0], col->ne[1]*col->ne[2]);
        y = matmul(ctx, weights, columns);
        y = ggml_cont(ctx, ggml_transpose(ctx, y));
    }
    y = ggml_reshape_3d(ctx, y, col->ne[1], col->ne[2], w->ne[3]);
    auto b = weight(name + ".bias");
    return ggml_add(ctx, y, ggml_reshape_3d(ctx, b, 1, 1, b->ne[0]));
}

Tensor Graph::depthwise_tiled(Tensor x, const std::string & name, int64_t first_width, uint32_t first_valid) {
    constexpr int64_t channels = 32;
    const int64_t input_width = first_width ? first_width : x->ne[0];
    const int64_t input_time = first_width ? x->ne[1]/first_width : x->ne[1];
    const int64_t input_channels = first_width ? x->ne[0] : x->ne[2];
    if (!first_width && input_channels <= channels) return conv2d(x, name, 2, true);
    auto w = weight(name + ".weight");
    auto b = weight(name + ".bias");
    require(ggml_is_contiguous(x) && w->ne[0] == 3 && w->ne[1] == 3 &&
            w->ne[2] == 1 && w->ne[3] == input_channels, VT_COHERE_TENSOR);
    const int64_t width = (input_width+1)/2, time = (input_time+1)/2;
    auto assembled = ggml_new_tensor_3d(ctx, GGML_TYPE_F32, width, time, input_channels);
    Tensor first_mask = nullptr;
    if (first_width && first_valid != input_time) {
        require(first_valid > 0 && first_valid < input_time);
        std::vector<float> keep(size_t(input_time), 0.0f);
        std::fill_n(keep.begin(), first_valid, 1.0f);
        first_mask = f32({1,input_time,1}, keep);
    }
    for (int64_t start = 0; start < input_channels; start += channels) {
        const auto count = std::min(channels, input_channels-start);
        Tensor data;
        if (first_width) {
            auto rows = ggml_view_2d(ctx, x, count, input_width*input_time, x->nb[1], size_t(start)*x->nb[0]);
            auto plane = ggml_cont(ctx, ggml_transpose(ctx, rows));
            plane = ggml_reshape_3d(ctx, plane, input_width, input_time, count);
            auto bias = weight("model.encoder.subsampler.layers.0.bias");
            bias = ggml_view_1d(ctx, bias, count, size_t(start)*bias->nb[0]);
            plane = ggml_add_inplace(ctx, plane, ggml_reshape_3d(ctx, bias, 1, 1, count));
            if (first_mask) plane = ggml_mul_inplace(ctx, plane, first_mask);
            plane = ggml_silu_inplace(ctx, plane);
            data = ggml_reshape_4d(ctx, plane, input_width, input_time, 1, count);
        } else {
            data = ggml_view_4d(ctx, x, input_width, input_time, 1, count,
                               x->nb[1], x->nb[2], x->nb[2], size_t(start)*x->nb[2]);
        }
        auto kernel = ggml_view_4d(ctx, w, 3, 3, 1, count,
                                   w->nb[1], w->nb[2], w->nb[3], size_t(start)*w->nb[3]);
        Tensor out;
        if (s.depthwise_execution == VT_COHERE_DEPTHWISE_DIRECT && data->type == GGML_TYPE_F32 &&
            (kernel->type == GGML_TYPE_F32 || kernel->type == GGML_TYPE_F16)) {
            out = ggml_conv_2d_dw_direct(ctx, kernel,
                                       ggml_reshape_3d(ctx, data, input_width, input_time, count),
                                       2, 2, 1, 1, 1, 1);
        } else {
            auto col = ggml_im2col(ctx, kernel, data, 2, 2, 1, 1, 1, 1, true, GGML_TYPE_F32);
            if (s.observer) s.ledger.depthwise_im2col = std::max(s.ledger.depthwise_im2col, uint64_t(ggml_nbytes(col)));
            out = matmul(ctx, ggml_reshape_3d(ctx, kernel, 9, 1, count),
                         ggml_reshape_3d(ctx, col, 9, width*time, count));
        }
        out = ggml_reshape_3d(ctx, out, width, time, count);
        auto bias = ggml_view_1d(ctx, b, count, size_t(start)*b->nb[0]);
        out = ggml_add(ctx, out, ggml_reshape_3d(ctx, bias, 1, 1, count));
        auto dst = ggml_view_3d(ctx, assembled, width, time, count,
                                assembled->nb[1], assembled->nb[2], size_t(start)*assembled->nb[2]);
        expand(ggml_cpy(ctx, out, dst));
    }
    return assembled;
}

Tensor Graph::first_channel_activation(Tensor raw, int64_t width, uint32_t valid) {
    require(raw->ne[0]%8==0 && width%8==0,VT_COHERE_TENSOR);
    auto x = ggml_reshape_3d(ctx, raw, raw->ne[0], width, raw->ne[1]/width);
    x = ggml_add_inplace(ctx, x, weight("model.encoder.subsampler.layers.0.bias"));
    if (valid != x->ne[2]) {
        require(valid > 0 && valid < x->ne[2]);
        std::vector<float> keep(size_t(x->ne[2]),0.f);
        std::fill_n(keep.begin(),valid,1.f);
        x = ggml_mul_inplace(ctx, x, f32({1,1,x->ne[2]},keep));
    }
    return ggml_silu_inplace(ctx,x);
}

Tensor Graph::channel_depthwise(Tensor x, const std::string & name) {
    require(s.depthwise_execution == VT_COHERE_DEPTHWISE_DIRECT,VT_COHERE_STATE);
    auto w = weight(name + ".weight");
    require(w->ne[0]==3 && w->ne[1]==3 && w->ne[2]==1 && w->ne[3]==x->ne[0] &&
            (w->type==GGML_TYPE_F32 || w->type==GGML_TYPE_F16),VT_COHERE_TENSOR);
    w = ggml_cont(ctx,ggml_permute(ctx,w,1,2,3,0));
    w = ggml_view_4d(ctx,w,x->ne[0],3,3,1,w->nb[1],w->nb[2],w->nb[0],0);
    w = ggml_permute(ctx,w,3,0,1,2);
    auto data = ggml_permute(ctx,x,2,0,1,3);
    auto out = ggml_conv_2d_dw_direct(ctx,w,data,2,2,1,1,1,1);
    out = ggml_permute(ctx,out,1,2,0,3);
    out = ggml_add_inplace(ctx,out,weight(name + ".bias"));
    return ggml_cont(ctx,ggml_permute(ctx,out,2,0,1,3));
}

Tensor Graph::first_subsample_pair(Tensor x, uint32_t valid) {
    auto w = weight("model.encoder.subsampler.layers.0.weight");
    auto col = ggml_im2col(ctx, w, x, 2, 2, 1, 1, 1, 1, true, GGML_TYPE_F32);
    auto weights = ggml_reshape_2d(ctx, w, w->ne[0]*w->ne[1]*w->ne[2], w->ne[3]);
    auto columns = ggml_reshape_2d(ctx, col, col->ne[0], col->ne[1]*col->ne[2]);
    auto raw = matmul(ctx, weights, columns);
    if (s.observer) s.ledger.first_conv = ggml_nbytes(raw);
    if (s.frontend_layout == VT_COHERE_FRONTEND_CHANNEL_FAST && raw->ne[0]%8==0 && col->ne[1]%8==0)
        return channel_depthwise(first_channel_activation(raw,col->ne[1],(valid+1)/2),
                                 "model.encoder.subsampler.layers.2");
    return depthwise_tiled(raw, "model.encoder.subsampler.layers.2", col->ne[1], (valid+1)/2);
}

Tensor Graph::subsample(Tensor x, uint32_t valid) {
    require(s.frontend_layout != VT_COHERE_FRONTEND_CHANNEL_FAST ||
            s.depthwise_execution == VT_COHERE_DEPTHWISE_DIRECT,VT_COHERE_STATE);
    const std::string p = "model.encoder.subsampler.";
    auto mask = [&](Tensor a, uint32_t stride) {
        valid = (valid+stride-1)/stride;
        if (a->ne[1] == valid) return a;
        require(valid && valid < a->ne[1]);
        std::vector<float> keep(size_t(a->ne[1]), 0.0f);
        std::fill_n(keep.begin(), valid, 1.0f);
        return ggml_mul_inplace(ctx, a, f32({1,a->ne[1],1}, keep));
    };
    uint32_t next_stage = 1;
    if (m.c.subsampling_channels > 32 && m.c.subsampling_stages > 1) {
        x = first_subsample_pair(x, valid);
        valid = (valid+1)/2;
        x = mask(x, 2);
        x = ggml_silu_inplace(ctx, mask(conv2d(x, p + "layers.3", 1, false), 1));
        next_stage = 2;
    } else {
        x = ggml_silu_inplace(ctx, mask(conv2d(x, p + "layers.0", 2, false), 2));
        if (s.observer) s.ledger.first_conv = ggml_nbytes(x);
    }
    for (uint32_t i = next_stage; i < m.c.subsampling_stages; ++i) {
        const auto depthwise = p + "layers." + std::to_string(3*i-1);
        x = mask(i == 1 ? depthwise_tiled(x, depthwise) : conv2d(x, depthwise, 2, true), 2);
        x = ggml_silu_inplace(ctx, mask(conv2d(x, p + "layers." + std::to_string(3*i), 1, false), 1));
    }
    const auto width = x->ne[0]*x->ne[2], time = x->ne[1];
    x = ggml_cont(ctx, ggml_permute(ctx, x, 0, 2, 1, 3));
    return linear(ggml_reshape_2d(ctx, x, width, time), p + "linear", true);
}

Tensor Graph::encoder_layer(Tensor x, uint32_t i) {
#ifdef GGML_METAL_CB_PROFILE
    position_layer=i;position_encoder=true;
#endif
    const auto & c = m.c;
    const auto p = "model.encoder.layers." + std::to_string(i) + ".";
    auto f = ffn(norm(x, p + "norm_feed_forward1", c.encoder_epsilon), p + "feed_forward1", true);
    x = ggml_add(ctx, x, ggml_scale(ctx, f, 0.5f));
#ifdef GGML_METAL_CB_PROFILE
    class_mark(i,2);
#endif
    auto a = norm(x, p + "norm_self_att", c.encoder_epsilon);
    const auto d = c.encoder_hidden/c.encoder_heads;
    auto q = rope(head_norm(linear(a, p + "self_attn.q_proj"), p + "self_attn.q_norm",
                            c.encoder_heads, d, c.encoder_epsilon), 0);
    auto k = rope(head_norm(linear(a, p + "self_attn.k_proj"), p + "self_attn.k_norm",
                            c.encoder_heads, d, c.encoder_epsilon), 0);
    auto v = ggml_reshape_3d(ctx, linear(a, p + "self_attn.v_proj"), d, c.encoder_heads, a->ne[1]);
    x = ggml_add(ctx, x, linear(attention(q,k,v), p + "self_attn.o_proj", true));
#ifdef GGML_METAL_CB_PROFILE
    class_mark(i,3);
#endif
    auto cv = linear(norm(x, p + "norm_conv", c.encoder_epsilon), p + "conv.pointwise_conv1", true);
    const auto h = c.encoder_hidden;
    auto left = ggml_view_2d(ctx, cv, h, cv->ne[1], cv->nb[1], 0);
    auto right = ggml_view_2d(ctx, cv, h, cv->ne[1], cv->nb[1], h*sizeof(float));
    cv = ggml_mul(ctx, left, ggml_sigmoid(ctx, right));
#ifdef GGML_METAL_CB_PROFILE
    const bool layout=s.encoder_layout!=0;
    require(!layout||(resident_encoder_graph&&s.experiment&&h==768&&c.convolution_kernel==9&&cv->type==GGML_TYPE_F32&&ggml_is_contiguous(cv)),VT_COHERE_STATE);
    auto layout_input=cv;
    if(!layout)
#endif
    cv = ggml_cont(ctx, ggml_transpose(ctx, cv));
    const auto time = x->ne[1];
    auto kernel = weight(p + "conv.depthwise_conv.weight");
    kernel = ggml_reshape_4d(ctx, kernel, 1, kernel->ne[0], 1, h);
    Tensor columns;
#ifdef GGML_METAL_CB_PROFILE
    if(layout) {
        Tensor args[]={layout_input};
        columns=ggml_custom_4d(ctx,GGML_TYPE_F32,c.convolution_kernel,1,time,h,args,1,nullptr,1,const_cast<char *>("vt_cohere_encoder_columns_v1"));
        class_kinds[columns]=10;
    }else
#endif
    columns = ggml_im2col(ctx, kernel, ggml_reshape_4d(ctx, cv, 1, time, 1, h),
                         1, 1, 0, int(c.convolution_kernel/2), 1, 1, true, GGML_TYPE_F32);
#ifdef GGML_METAL_CB_PROFILE
    if(s.encoder_layout_capture){ggml_set_output(columns);encoder_layout_sites.push_back(columns);}
#endif
    columns = ggml_reshape_3d(ctx, columns, c.convolution_kernel, time, h);
    cv = matmul(ctx, ggml_reshape_3d(ctx, kernel, c.convolution_kernel, 1, h), columns);
    cv = ggml_reshape_2d(ctx, cv, time, h);
#ifdef GGML_METAL_CB_PROFILE
    if(layout) {
        Tensor args[]={cv,weight(p+"conv.depthwise_conv.bias")};
        cv=ggml_custom_4d(ctx,GGML_TYPE_F32,h,time,1,1,args,2,nullptr,1,const_cast<char *>("vt_cohere_encoder_bias_layout_v1"));
        class_kinds[cv]=8;
    }else
#endif
    {
        cv = ggml_cont(ctx, ggml_transpose(ctx, cv));
        cv = ggml_add(ctx, cv, weight(p + "conv.depthwise_conv.bias"));
    }
#ifdef GGML_METAL_CB_PROFILE
    if(s.encoder_layout_capture){ggml_set_output(cv);encoder_layout_sites.push_back(cv);}
#endif
    auto variance = ggml_scale_bias(ctx, weight(p + "conv.norm.running_var"), 1.0f, 1e-5f);
    auto scale = ggml_div(ctx, weight(p + "conv.norm.weight"), ggml_sqrt(ctx, variance));
    cv = ggml_mul(ctx, ggml_sub(ctx, cv, weight(p + "conv.norm.running_mean")), scale);
    cv = ggml_add(ctx, cv, weight(p + "conv.norm.bias"));
    cv = ggml_silu(ctx, cv);
    x = ggml_add(ctx, x, linear(cv, p + "conv.pointwise_conv2", true));
#ifdef GGML_METAL_CB_PROFILE
    class_mark(i,4);
#endif
    f = ffn(norm(x, p + "norm_feed_forward2", c.encoder_epsilon), p + "feed_forward2", true);
    x=ggml_add(ctx, x, ggml_scale(ctx, f, 0.5f));
#ifdef GGML_METAL_CB_PROFILE
    class_mark(i,5);
#endif
    return x;
}

void Graph::expand(Tensor t) { ggml_build_forward_expand(graph, t); }
static bool abort_graph(void * data) {
    const auto &s = *static_cast<Session *>(data);
    return s.cancelled.load(std::memory_order_acquire) || cancel_requested(s.cancel_word);
}
void Graph::run(const std::vector<Tensor> & outputs) {
    if(build_start) {
        ++s.profile.calls[VT_COHERE_PROFILE_BUILD];
        s.profile.nanoseconds[VT_COHERE_PROFILE_BUILD]+=profile_now()-build_start;
        build_start=0;
    }
    Event prepare(m,VT_COHERE_EVENT_PREPARE,s.diagnostic_policy==VT_COHERE_RESIDENCY);
    s.check();
    for (auto t : outputs) {
        ggml_set_output(t);
        expand(t);
    }
    for (int i = 0; i < ggml_graph_n_nodes(graph); ++i)
        require(ggml_backend_supports_op(m.backend, ggml_graph_node(graph, i)), VT_COHERE_UNSUPPORTED);
    {
    ProfileSpan timing(s,VT_COHERE_PROFILE_ARENA);
    if(m.hooks.admit) {
        size_t bytes=0;
        ggml_gallocr_reserve_n_size(allocator,graph,nullptr,nullptr,&bytes);
        size_t tensors=0;
        for(auto t=ggml_get_first_tensor(ctx);t;t=ggml_get_next_tensor(ctx,t))++tensors;
        m.admit(VT_COHERE_MEM_ARENA,m.buffer_request(bytes,tensors));
        require(ggml_gallocr_reserve(allocator,graph),VT_COHERE_MEMORY);
    }
    require(ggml_gallocr_alloc_graph(allocator, graph), VT_COHERE_MEMORY);
    timing.bytes=ggml_gallocr_get_buffer_size(allocator,0);
    }
    s.scratch_bytes = std::max(s.scratch_bytes, uint64_t(ggml_gallocr_get_buffer_size(allocator, 0)));
    sample();
    for (const auto & input : inputs) {
        ProfileSpan timing(s,VT_COHERE_PROFILE_INPUT,input.second.size());
        ggml_backend_tensor_set(input.first, input.second.data(), 0, input.second.size());
    }
    prepare.finish();
    Event compute(m,VT_COHERE_EVENT_COMPUTE,s.diagnostic_policy==VT_COHERE_RESIDENCY);
    if (m.o.backend == VT_COHERE_CPU)
        ggml_backend_cpu_set_abort_callback(m.backend, abort_graph, &s);
#ifdef GGML_METAL_CB_PROFILE
    if(m.o.backend==VT_COHERE_METAL)require(ggml_backend_metal_encoder_one_cb(m.backend,m.encoder_one_cb&&resident_encoder_graph),VT_COHERE_STATE);
    if(m.position_tracking) {
        if(m.position_mode>=2)require(ggml_backend_metal_class_graph(m.backend,class_tags.data(),uint32_t(class_tags.size())),VT_COHERE_STATE);
        else require(ggml_backend_metal_position_graph(m.backend,position_tags.data(),uint32_t(position_tags.size())),VT_COHERE_STATE);
    }
    if(m.cb_profile)require(ggml_backend_metal_cb_profile_tag(m.backend,s.profile_phase,s.profile_layer),VT_COHERE_STATE);
#endif
    ggml_status result;
    {
        ProfileSpan timing(s,VT_COHERE_PROFILE_COMPUTE);
        result=ggml_backend_graph_compute(m.backend, graph);
    }
    if (m.o.backend == VT_COHERE_CPU)
        ggml_backend_cpu_set_abort_callback(m.backend, nullptr, nullptr);
    s.check();
    require(result == GGML_STATUS_SUCCESS, VT_COHERE_COMPUTE);
    compute.finish();
    if (s.observer && m.o.backend == VT_COHERE_CPU)
        m.cpu_work = std::max(m.cpu_work, uint64_t(ggml_graph_plan(graph, int(m.o.threads), nullptr).work_size));
    touch_arena();
    sample();
}
void Graph::rerun() {
    s.check();
    for (const auto & input : inputs) {
        ProfileSpan timing(s,VT_COHERE_PROFILE_INPUT,input.second.size());
        ggml_backend_tensor_set(input.first, input.second.data(), 0, input.second.size());
    }
    ggml_status result;
    {
        ProfileSpan timing(s,VT_COHERE_PROFILE_COMPUTE);
        result=ggml_backend_graph_compute(m.backend, graph);
    }
    s.check();
    require(result == GGML_STATUS_SUCCESS, VT_COHERE_COMPUTE);
}
std::vector<float> Graph::read(Tensor t) {
    require(t->type == GGML_TYPE_F32 && ggml_is_contiguous(t), VT_COHERE_COMPUTE);
    m.admit(VT_COHERE_MEM_HOST,ggml_nbytes(t));
    std::vector<float> result(size_t(ggml_nelements(t)));
    {
        ProfileSpan timing(s,VT_COHERE_PROFILE_READBACK,ggml_nbytes(t));
        ggml_backend_tensor_get(t, result.data(), 0, ggml_nbytes(t));
    }
    sample(result.capacity()*sizeof(float));
    {
        ProfileSpan timing(s,VT_COHERE_PROFILE_FINITE,ggml_nbytes(t));
        for (float x : result) require(std::isfinite(x), VT_COHERE_COMPUTE);
    }
    return result;
}

static std::vector<float> subsample(Session & s, const float * mel, uint32_t frames, uint32_t valid) {
    CB_TAG(s,3,64);
    const auto bins = s.model->c.mel_bins;
    Graph g(s);
    auto in = g.input(GGML_TYPE_F32, {bins, frames, 1}, mel, size_t(frames)*bins*sizeof(float),
                      size_t(frames-valid)*bins*sizeof(float));
    auto out = g.subsample(in, valid);
    const auto factor = 1u << s.model->c.subsampling_stages;
    const auto rows = (valid+factor-1)/factor;
    if (out->ne[1] != rows) out = ggml_view_2d(g.ctx, out, out->ne[0], rows, out->nb[1], 0);
    g.run({out});
    s.frames = uint32_t(out->ne[1]);
    return g.read(out);
}

static std::vector<float> encoder_block(Session & s, const std::vector<float> & hidden, uint32_t layer) {
    CB_TAG(s,4,layer);
    Graph g(s);
    auto out = g.encoder_layer(g.f32({s.model->c.encoder_hidden, s.frames}, hidden), layer);
    g.run({out});
    return g.read(out);
}

static std::vector<float> bridge(Session & s, const std::vector<float> & hidden, float * final = nullptr) {
    CB_TAG(s,5,64);
    const auto & c = s.model->c;
    Graph g(s);
    auto normalized = g.norm(g.f32({c.encoder_hidden, s.frames}, hidden), "model.encoder.out_norm", c.encoder_epsilon);
    auto out = g.linear(normalized, "model.multi_modal_projector.linear");
    if (final) {
        g.run({normalized, out});
        ggml_backend_tensor_get(normalized, final, 0, ggml_nbytes(normalized));
    } else {
        g.run({out});
    }
    return g.read(out);
}

void allocate_cache(Session & s) {
    s.verify_cache.clear();
    const auto & c = s.model->c;
    const bool grow = s.experiment && s.model->o.max_tokens == 512 && s.greedy_policy==VT_COHERE_GREEDY_OFF;
    s.self_capacity = grow ? 64 : s.model->o.max_tokens;
    s.model->admit(VT_COHERE_MEM_METADATA,((4*c.decoder_layers+16)+(grow?2*c.decoder_layers+16:0))*ggml_tensor_overhead());
    s.cache_ctx = std::make_unique<Context>((4*c.decoder_layers+16)*ggml_tensor_overhead());
    if (grow) s.self_ctx = std::make_unique<Context>((2*c.decoder_layers+16)*ggml_tensor_overhead());
    auto self = grow ? s.self_ctx->ptr : s.cache_ctx->ptr;
    for (uint32_t i = 0; i < c.decoder_layers; ++i) {
        Cache cache;
        cache.self_k = ggml_new_tensor_3d(self, GGML_TYPE_F32, c.decoder_head_dim,
                                          c.decoder_kv_heads, s.self_capacity);
        cache.self_v = ggml_dup_tensor(self, cache.self_k);
        cache.cross_k = ggml_new_tensor_3d(*s.cache_ctx, GGML_TYPE_F32, c.decoder_head_dim,
                                           c.decoder_heads, s.frames);
        cache.cross_v = ggml_dup_tensor(*s.cache_ctx, cache.cross_k);
        s.cache.push_back(cache);
    }
    const auto buft=ggml_backend_get_default_buffer_type(s.model->backend);
    uint64_t bytes=ggml_backend_alloc_ctx_tensors_from_buft_size(*s.cache_ctx,buft);
    if(grow)bytes+=ggml_backend_alloc_ctx_tensors_from_buft_size(*s.self_ctx,buft);
    s.model->admit(VT_COHERE_MEM_CACHE,s.model->buffer_request(bytes,4*c.decoder_layers));
    s.cache_buffer.ptr = ggml_backend_alloc_ctx_tensors(*s.cache_ctx, s.model->backend);
    require(s.cache_buffer.ptr != nullptr, VT_COHERE_MEMORY);
    if (grow) {
        s.self_buffer.ptr = ggml_backend_alloc_ctx_tensors(*s.self_ctx, s.model->backend);
        require(s.self_buffer.ptr != nullptr, VT_COHERE_MEMORY);
        ggml_backend_buffer_clear(s.self_buffer.ptr, 0);
    }
}

void grow_self_cache(Session & s) {
    s.verify_cache.clear();
    if (!s.experiment || s.model->o.max_tokens != 512 || s.position < s.self_capacity) return;
    ProfileSpan timing(s,VT_COHERE_PROFILE_GROWTH);
    s.check();
    require(s.position == s.self_capacity && s.self_capacity < 512, VT_COHERE_LIMIT);
    const auto & c = s.model->c;
    const uint32_t capacity = std::min(512u, s.self_capacity*2);
    s.model->admit(VT_COHERE_MEM_METADATA,(2*c.decoder_layers+16)*ggml_tensor_overhead());
    auto ctx = std::make_unique<Context>((2*c.decoder_layers+16)*ggml_tensor_overhead());
    std::vector<std::pair<Tensor,Tensor>> tensors;
    for (uint32_t i = 0; i < c.decoder_layers; ++i) {
        auto k = ggml_new_tensor_3d(*ctx, GGML_TYPE_F32, c.decoder_head_dim,c.decoder_kv_heads,capacity);
        tensors.emplace_back(k, ggml_dup_tensor(*ctx,k));
    }
    Buffer bank;
    const size_t prefix = size_t(s.position)*c.decoder_head_dim*c.decoder_kv_heads*sizeof(float);
    timing.bytes=uint64_t(prefix)*2*c.decoder_layers;
    const auto new_bytes=ggml_backend_alloc_ctx_tensors_from_buft_size(*ctx,ggml_backend_get_default_buffer_type(s.model->backend));
    s.model->admit(VT_COHERE_MEM_GROWTH,s.model->buffer_request(new_bytes,2*c.decoder_layers)+std::min(prefix,size_t(256*1024)));
    std::vector<uint8_t> staging(std::min(prefix,size_t(256*1024)));
    struct Phase {
        Session & s; uint32_t before;
        ~Phase() { s.ledger.phase = before; }
    } phase{s,s.ledger.phase};
    s.ledger.phase = VT_COHERE_SELF_KV_GROW;
    bank.ptr = ggml_backend_alloc_ctx_tensors(*ctx, s.model->backend);
    if (!bank.ptr) {
        s.sample(0,ggml_get_mem_size(*ctx),staging.capacity());
        throw Failure{VT_COHERE_MEMORY};
    }
    auto checkpoint = [&] {
        s.sample(0,ggml_get_mem_size(*ctx),staging.capacity(),ggml_backend_buffer_get_size(bank.ptr));
    };
    try {
        ggml_backend_buffer_clear(bank.ptr, 0);
        checkpoint();
        s.check();
        for (uint32_t i = 0; i < c.decoder_layers; ++i) {
            for (auto pair : {std::make_pair(s.cache[i].self_k,tensors[i].first),
                              std::make_pair(s.cache[i].self_v,tensors[i].second)}) {
                for (size_t off = 0; off < prefix;) {
                    s.check();
                    const auto n = std::min(staging.size(),prefix-off);
                    ggml_backend_tensor_get(pair.first,staging.data(),off,n);
                    ggml_backend_tensor_set(pair.second,staging.data(),off,n);
                    off += n;
                }
            }
        }
        checkpoint();
        s.check();
    } catch (...) {
        bank.clear();ctx.reset();std::vector<uint8_t>().swap(staging);
        s.sample();
        throw;
    }
    std::swap(s.self_buffer.ptr,bank.ptr);
    s.self_ctx.swap(ctx);
    for (uint32_t i = 0; i < c.decoder_layers; ++i) {
        s.cache[i].self_k=tensors[i].first;s.cache[i].self_v=tensors[i].second;
    }
    s.self_capacity=capacity;
    bank.clear();ctx.reset();std::vector<uint8_t>().swap(staging);
    s.sample();
}

static void cross_cache(Session & s, uint32_t i, const std::vector<float> & hidden) {
    CB_TAG(s,6,i);
    const auto & c = s.model->c;
    Graph g(s);
    const auto p = "model.decoder.layers." + std::to_string(i) + ".encoder_attn";
    auto x = g.f32({c.decoder_hidden, s.frames}, hidden);
    auto k = g.head_norm(g.linear(x, p + ".k_proj"), p + ".k_norm",
                         c.decoder_heads, c.decoder_head_dim, c.decoder_epsilon);
    auto v = ggml_reshape_3d(g.ctx, g.linear(x, p + ".v_proj"),
                             c.decoder_head_dim, c.decoder_heads, s.frames);
    g.run({ggml_cpy(g.ctx, k, s.cache[i].cross_k), ggml_cpy(g.ctx, v, s.cache[i].cross_v)});
}

static void touch_weights(Session & s);

void encode(Session & s, const float * mel, uint32_t frames, uint32_t valid, float * final, float * projected) {
    if(s.encoder_execution!=VT_COHERE_ENCODER_REFERENCE) {
        encode_resident(s,mel,frames,valid,final,projected);return;
    }
    const auto & c = s.model->c;
    const uint64_t features = size_t(frames)*c.mel_bins*sizeof(float);
    if (s.experiment) {
        s.ledger.phase = VT_COHERE_TOUCH;
        if(s.diagnostic_policy==VT_COHERE_RESIDENCY)touch_weights(s);
        s.sample();
        s.ledger.first_conv = s.ledger.depthwise_im2col = 0;
        s.ledger.phase = VT_COHERE_FRONTEND;
        s.ledger.host_data = features;
    }
    auto hidden = subsample(s, mel, frames, valid);
    if (s.experiment) s.ledger.phase = VT_COHERE_ENCODER;
    for (uint32_t i = 0; i < c.encoder_layers; ++i) {
        if (s.experiment) s.ledger.host_data = features + hidden.capacity()*sizeof(float);
        hidden = encoder_block(s, hidden, i);
    }
    if (s.experiment) {
        s.ledger.phase = VT_COHERE_BRIDGE;
        s.ledger.host_data = features + hidden.capacity()*sizeof(float);
    }
    hidden = bridge(s, hidden, final);
    if (projected) std::memcpy(projected, hidden.data(), hidden.size()*sizeof(float));
    if (s.experiment) {
        s.ledger.phase = VT_COHERE_CACHE;
        s.ledger.host_data = features + hidden.capacity()*sizeof(float);
    }
    allocate_cache(s);
    if (s.experiment) {
        ggml_backend_buffer_clear(s.cache_buffer.ptr, 0);
        s.sample();
    }
    for (uint32_t i = 0; i < c.decoder_layers; ++i) cross_cache(s, i, hidden);
    s.check();
    s.ready = true;
}

Tensor Graph::decoder_layer(Tensor x, uint32_t i,uint32_t position) {
#ifdef GGML_METAL_CB_PROFILE
    position_layer=i;position_projection=0;position_encoder=false;
#endif
    const auto & c = m.c;
    auto & cache = s.cache[i];
    const auto p = "model.decoder.layers." + std::to_string(i) + ".";
    auto a = norm(x, p + "input_layernorm", c.decoder_epsilon);
    std::vector<Tensor> qkv;
#ifdef GGML_METAL_CB_PROFILE
    if(s.decoder_partition||s.decoder_partition_capture)qkv=decoder_group(a,{p+"self_attn.q_proj",p+"self_attn.k_proj",p+"self_attn.v_proj"});
#endif
    Tensor q,k;
#ifdef GGML_METAL_CB_PROFILE
    if(s.decoder_partition==2||s.decoder_partition_capture) {
        auto transformed=decoder_heads(qkv[0],qkv[1],p+"self_attn.",position);q=transformed[0];k=transformed[1];
    }else
#endif
    {
    q = rope(head_norm(qkv.empty()?linear(a,p+"self_attn.q_proj"):qkv[0], p + "self_attn.q_norm",
                                c.decoder_heads, c.decoder_head_dim, c.decoder_epsilon), position);
    k = rope(head_norm(qkv.empty()?linear(a,p+"self_attn.k_proj"):qkv[1], p + "self_attn.k_norm",
                                c.decoder_kv_heads, c.decoder_head_dim, c.decoder_epsilon), position);
    }
    auto v = ggml_reshape_3d(ctx, qkv.empty()?linear(a,p+"self_attn.v_proj"):qkv[2],
                             c.decoder_head_dim, c.decoder_kv_heads, 1);
    auto append = [&](Tensor value, Tensor store) {
        auto dst = ggml_view_3d(ctx, store, store->ne[0], store->ne[1], 1,
                                store->nb[1], store->nb[2], size_t(position)*store->nb[2]);
        expand(ggml_cpy(ctx, value, dst));
        return ggml_view_3d(ctx, store, store->ne[0], store->ne[1], position+1,
                           store->nb[1], store->nb[2], 0);
    };
    k = append(k, cache.self_k);
    v = append(v, cache.self_v);
    x = decoder_residual(attention(q,k,v),x,p+"self_attn.o_proj");
    a = norm(x, p + "post_attention_layernorm", c.decoder_epsilon);
    q = head_norm(linear(a, p + "encoder_attn.q_proj"), p + "encoder_attn.q_norm",
                     c.decoder_heads, c.decoder_head_dim, c.decoder_epsilon);
    x = decoder_residual(attention(q,cache.cross_k,cache.cross_v),x,p+"encoder_attn.o_proj");
#ifdef GGML_METAL_CB_PROFILE
    if(s.decoder_partition||s.decoder_partition_capture) {
        auto gateup=decoder_group(norm(x,p+"final_layernorm",c.decoder_epsilon),{p+"mlp.gate_proj",p+"mlp.up_proj"});
        return decoder_residual(ggml_mul(ctx,ggml_silu(ctx,gateup[0]),gateup[1]),x,p+"mlp.down_proj");
    }
#endif
    return ggml_add(ctx,x,ffn(norm(x,p+"final_layernorm",c.decoder_epsilon),p+"mlp",false));
}

#ifdef GGML_METAL_CB_PROFILE
Tensor Graph::rows_attention(Tensor q,Tensor k,Tensor v,bool causal,Tensor dyn,uint32_t tmin) {
    const int64_t time=k->ne[2],heads=q->ne[1],columns=q->ne[2];
    require(q->type==GGML_TYPE_F32&&ggml_is_contiguous(q)&&q->ne[0]==128&&k->ne[0]==128&&v->ne[2]>=time&&(causal?v->ne[2]%4==0:v->ne[2]==time)&&columns>=1&&columns<=8,VT_COHERE_STATE);
    require(!dyn||(causal&&tmin>=1&&int64_t(tmin)+columns-1<=time),VT_COHERE_STATE);
    const int n=dyn?1:0;
    auto tag=[&](Tensor t){if(dyn)std::memcpy(reinterpret_cast<char *>(t->op_params)+48,&tmin,4);return t;};
    Tensor kq_args[]={k,q,dyn};
    auto scores=tag(ggml_custom_4d(ctx,GGML_TYPE_F32,time,heads,columns,1,kq_args,2+n,nullptr,1,const_cast<char *>(causal?"vt_cohere_kq_rows_causal_v1":"vt_cohere_kq_rows_v1")));
    Tensor sm_args[]={scores,dyn};
    auto probs=tag(ggml_custom_4d(ctx,GGML_TYPE_F32,time,heads,columns,1,sm_args,1+n,nullptr,1,const_cast<char *>(causal?"vt_cohere_softmax_rows_causal_v1":"vt_cohere_softmax_rows_v1")));
    auto vt=ggml_cont(ctx,ggml_permute(ctx,v,1,2,0,3));
    Tensor av_args[]={vt,probs,dyn};
    return tag(ggml_custom_4d(ctx,GGML_TYPE_F32,q->ne[0]*heads,columns,1,1,av_args,2+n,nullptr,1,const_cast<char *>(causal?"vt_cohere_av_rows_causal_v1":"vt_cohere_av_rows_v1")));
}
Tensor Graph::verifier_chain_layer(Tensor x,uint32_t i,Tensor positions,Tensor tfirst,uint32_t tmin,uint32_t span) {
    const auto & c = m.c;
    auto & cache = s.cache[i];
    const uint32_t count=uint32_t(x->ne[1]);
    require(verifier_v2&&s.decoder_partition==1&&!s.decoder_partition_capture&&greedy_decoder_graph&&count>=1&&count<=8&&span<=s.self_capacity&&
            positions->type==GGML_TYPE_I32&&ggml_nelements(positions)==count,VT_COHERE_STATE);
    const auto p = "model.decoder.layers." + std::to_string(i) + ".";
    auto at=[&](Tensor h){return ggml_rope_ext(ctx,h,positions,nullptr,int(h->ne[0]),GGML_ROPE_TYPE_NEOX,int(m.o.max_tokens),m.c.rope_theta,1.0f,0.0f,1.0f,0.0f,0.0f);};
    auto a = norm(x, p + "input_layernorm", c.decoder_epsilon);
    auto qkv=decoder_group(a,{p+"self_attn.q_proj",p+"self_attn.k_proj",p+"self_attn.v_proj"});
    auto q = at(head_norm(qkv[0], p + "self_attn.q_norm", c.decoder_heads, c.decoder_head_dim, c.decoder_epsilon));
    auto k = at(head_norm(qkv[1], p + "self_attn.k_norm", c.decoder_kv_heads, c.decoder_head_dim, c.decoder_epsilon));
    auto v = ggml_reshape_3d(ctx, qkv[2], c.decoder_head_dim, c.decoder_kv_heads, count);
    for(auto pair:{std::make_pair(k,cache.self_k),std::make_pair(v,cache.self_v)}) {
        auto store=pair.second;
        auto rows=ggml_view_2d(ctx,store,store->ne[0]*store->ne[1],store->ne[2],store->nb[2],0);
        expand(ggml_set_rows(ctx,rows,ggml_reshape_2d(ctx,pair.first,store->ne[0]*store->ne[1],count),positions));
    }
    auto kv=ggml_view_3d(ctx,cache.self_k,cache.self_k->ne[0],cache.self_k->ne[1],span,cache.self_k->nb[1],cache.self_k->nb[2],0);
    const int64_t padded=std::min<int64_t>((int64_t(span)+3)/4*4,cache.self_v->ne[2]);
    auto vv=ggml_view_3d(ctx,cache.self_v,cache.self_v->ne[0],cache.self_v->ne[1],padded,cache.self_v->nb[1],cache.self_v->nb[2],0);
    x = decoder_residual(rows_attention(q,kv,vv,true,tfirst,tmin),x,p+"self_attn.o_proj");
    a = norm(x, p + "post_attention_layernorm", c.decoder_epsilon);
    auto cq=head_norm(decoder_group(a,{p+"encoder_attn.q_proj"})[0], p + "encoder_attn.q_norm", c.decoder_heads, c.decoder_head_dim, c.decoder_epsilon);
    x = decoder_residual(rows_attention(cq,cache.cross_k,cache.cross_v,false),x,p+"encoder_attn.o_proj");
    auto gu=decoder_group(norm(x,p+"final_layernorm",c.decoder_epsilon),{p+"mlp.gate_proj",p+"mlp.up_proj"});
    return decoder_residual(ggml_mul(ctx,ggml_silu(ctx,gu[0]),gu[1]),x,p+"mlp.down_proj");
}
Tensor Graph::verifier_layer(Tensor x,uint32_t i,uint32_t position) {
    const auto & c = m.c;
    auto & cache = s.cache[i];
    const uint32_t count=uint32_t(x->ne[1]);
    require(s.decoder_partition==1&&!s.decoder_partition_capture&&greedy_decoder_graph&&count>=1&&count<=8&&position+count<=s.self_capacity,VT_COHERE_STATE);
    const auto p = "model.decoder.layers." + std::to_string(i) + ".";
    auto a = norm(x, p + "input_layernorm", c.decoder_epsilon);
    auto qkv=decoder_group(a,{p+"self_attn.q_proj",p+"self_attn.k_proj",p+"self_attn.v_proj"});
    auto q = rope(head_norm(qkv[0], p + "self_attn.q_norm", c.decoder_heads, c.decoder_head_dim, c.decoder_epsilon), position);
    auto k = rope(head_norm(qkv[1], p + "self_attn.k_norm", c.decoder_kv_heads, c.decoder_head_dim, c.decoder_epsilon), position);
    auto v = ggml_reshape_3d(ctx, qkv[2], c.decoder_head_dim, c.decoder_kv_heads, count);
    for(auto pair:{std::make_pair(k,cache.self_k),std::make_pair(v,cache.self_v)}) {
        auto store=pair.second;
        expand(ggml_cpy(ctx,pair.first,ggml_view_3d(ctx,store,store->ne[0],store->ne[1],count,store->nb[1],store->nb[2],size_t(position)*store->nb[2])));
    }
    if(verifier_v2) {
        auto kv=ggml_view_3d(ctx,cache.self_k,cache.self_k->ne[0],cache.self_k->ne[1],position+count,cache.self_k->nb[1],cache.self_k->nb[2],0);
        const int64_t padded=std::min<int64_t>((int64_t(position+count)+3)/4*4,cache.self_v->ne[2]);
        auto vv=ggml_view_3d(ctx,cache.self_v,cache.self_v->ne[0],cache.self_v->ne[1],padded,cache.self_v->nb[1],cache.self_v->nb[2],0);
        x = decoder_residual(rows_attention(q,kv,vv,true),x,p+"self_attn.o_proj");
        a = norm(x, p + "post_attention_layernorm", c.decoder_epsilon);
        auto cq=head_norm(decoder_group(a,{p+"encoder_attn.q_proj"})[0], p + "encoder_attn.q_norm", c.decoder_heads, c.decoder_head_dim, c.decoder_epsilon);
        x = decoder_residual(rows_attention(cq,cache.cross_k,cache.cross_v,false),x,p+"encoder_attn.o_proj");
        auto gu=decoder_group(norm(x,p+"final_layernorm",c.decoder_epsilon),{p+"mlp.gate_proj",p+"mlp.up_proj"});
        return decoder_residual(ggml_mul(ctx,ggml_silu(ctx,gu[0]),gu[1]),x,p+"mlp.down_proj");
    }
    auto join=[&](const std::vector<Tensor> &parts){auto out=parts[0];for(size_t j=1;j<parts.size();++j)out=ggml_concat(ctx,out,parts[j],1);return out;};
    std::vector<Tensor> parts;
    for(uint32_t j=0;j<count;++j) {
        auto qj=count==1?q:ggml_view_3d(ctx,q,q->ne[0],q->ne[1],1,q->nb[1],q->nb[2],size_t(j)*q->nb[2]);
        auto kj=ggml_view_3d(ctx,cache.self_k,cache.self_k->ne[0],cache.self_k->ne[1],position+j+1,cache.self_k->nb[1],cache.self_k->nb[2],0);
        auto vj=ggml_view_3d(ctx,cache.self_v,cache.self_v->ne[0],cache.self_v->ne[1],position+j+1,cache.self_v->nb[1],cache.self_v->nb[2],0);
        parts.push_back(attention(qj,kj,vj));
    }
    x = decoder_residual(join(parts),x,p+"self_attn.o_proj");
    a = norm(x, p + "post_attention_layernorm", c.decoder_epsilon);
    parts.clear();
    for(uint32_t j=0;j<count;++j) {
        auto aj=count==1?a:ggml_view_2d(ctx,a,a->ne[0],1,a->nb[1],size_t(j)*a->nb[1]);
        auto qj=head_norm(linear(aj, p + "encoder_attn.q_proj"), p + "encoder_attn.q_norm", c.decoder_heads, c.decoder_head_dim, c.decoder_epsilon);
        parts.push_back(attention(qj,cache.cross_k,cache.cross_v));
    }
    x = decoder_residual(join(parts),x,p+"encoder_attn.o_proj");
    auto gateup=decoder_group(norm(x,p+"final_layernorm",c.decoder_epsilon),{p+"mlp.gate_proj",p+"mlp.up_proj"});
    return decoder_residual(ggml_mul(ctx,ggml_silu(ctx,gateup[0]),gateup[1]),x,p+"mlp.down_proj");
}
#endif

static void decode_layers(Session & s, int32_t token, float * logits, uint32_t layers) {
    grow_self_cache(s);
    CB_TAG(s,7,64);
    const auto & c = s.model->c;
    std::vector<float> hidden;
    {
        Graph g(s);
        auto id = g.input(GGML_TYPE_I32, {1}, &token, sizeof(token));
        auto out = ggml_get_rows(g.ctx, s.model->at("model.decoder.embed_tokens.weight"), id);
        g.run({out});
        hidden = g.read(out);
    }
    const uint64_t outer_host = s.ledger.host_data;
    for (uint32_t i = 0; i < layers; ++i) {
        if (s.observer) s.ledger.host_data = outer_host + hidden.capacity()*sizeof(float);
        Graph g(s);
        CB_TAG(s,7,i);
        auto out = g.decoder_layer(g.f32({c.decoder_hidden, 1}, hidden), i,s.position);
        g.run({out});
        hidden = g.read(out);
    }
    {
        Graph g(s);
        if (s.observer) s.ledger.host_data = outer_host + hidden.capacity()*sizeof(float);
        CB_TAG(s,8,64);
        auto x = g.norm(g.f32({c.decoder_hidden, 1}, hidden), "model.decoder.norm", c.decoder_epsilon);
        auto out = matmul(g.ctx, g.weight("model.decoder.embed_tokens.weight", true), x);
        g.run({out});
        auto values = g.read(out);
        s.check();
        std::memcpy(logits, values.data(), values.size()*sizeof(float));
    }
    s.ledger.host_data = outer_host;
    ++s.position;
}

void decode(Session & s, int32_t token, float * logits) {
    if(s.decoder_execution==VT_COHERE_DECODER_FAST) {
        CB_TAG(s,7,64);
        grow_self_cache(s);
        Graph g(s);
        auto id=g.input(GGML_TYPE_I32,{1},&token,sizeof(token));
        auto x=ggml_get_rows(g.ctx,s.model->at("model.decoder.embed_tokens.weight"),id);
        for(uint32_t i=0;i<s.model->c.decoder_layers;++i)x=g.decoder_layer(x,i,s.position);
        x=g.norm(x,"model.decoder.norm",s.model->c.decoder_epsilon);
        auto out=matmul(g.ctx,g.weight("model.decoder.embed_tokens.weight",true),x);
        g.run({out});
        auto values=g.read(out);
        s.check();
        std::memcpy(logits,values.data(),values.size()*sizeof(float));
        ++s.position;
        return;
    }
    decode_layers(s, token, logits, s.model->c.decoder_layers);
}

static void touch_weights(Session & s) {
    ++s.weight_touch_runs;
    auto & m = *s.model;
    auto expected_type = ggml_backend_get_default_buffer_type(m.backend);
    std::set<ggml_backend_buffer_t> banks;
    for (const auto & item : m.tensors) banks.insert(item.second->buffer);
    uint64_t capacity = 0;
    volatile uint8_t sink = 0;
    for (auto bank : banks) {
        require(ggml_backend_buffer_get_type(bank) == expected_type, VT_COHERE_UNSUPPORTED);
        if (m.o.backend == VT_COHERE_CPU) require(ggml_backend_buffer_is_host(bank), VT_COHERE_UNSUPPORTED);
        else require(std::strcmp(ggml_backend_buft_name(expected_type), "MTL0") == 0, VT_COHERE_UNSUPPORTED);
        auto p = static_cast<const volatile uint8_t *>(ggml_backend_buffer_get_base(bank));
        size_t bytes = ggml_backend_buffer_get_size(bank);
        require(p && bytes, VT_COHERE_MEMORY);
        for (size_t i = 0; i < bytes; i += 4096) sink ^= p[i];
        sink ^= p[bytes - 1];
        capacity += bytes;
    }
    require(capacity == m.weight_bytes, VT_COHERE_STATE);
    s.ledger.weight_bytes_touched = m.weight_payload;
}

static void fill_probe_cache(Session & s) {
    float values[1024];
    uint32_t bits = 0x92f6d901;
    for (auto & layer : s.cache) {
        for (auto t : {layer.self_k, layer.self_v, layer.cross_k, layer.cross_v}) {
            const size_t count = size_t(ggml_nelements(t));
            for (size_t pos = 0; pos < count;) {
                const size_t n = std::min(count-pos, sizeof(values)/sizeof(float));
                for (size_t j = 0; j < n; ++j) {
                    bits ^= bits << 13; bits ^= bits >> 17; bits ^= bits << 5;
                    values[j] = float(bits >> 8) * 0x1p-24f - 0.5f;
                }
                ggml_backend_tensor_set(t, values, pos*sizeof(float), n*sizeof(float));
                pos += n;
            }
        }
    }
    s.sample(0, 0, sizeof(values));
}

void probe(Session & s, uint32_t cycles) {
    auto & m = *s.model;
    require(ggml_is_quantized(m.at("model.encoder.layers.0.feed_forward1.up_proj.weight")->type) &&
            ggml_is_quantized(m.at("model.decoder.layers.0.mlp.gate_proj.weight")->type) &&
            ggml_is_quantized(m.at("model.decoder.embed_tokens.weight")->type), VT_COHERE_UNSUPPORTED);
    if (m.c.encoder_layers == 48 && m.c.encoder_hidden == 1280) {
        require(m.o.max_frames == 3501 && m.o.max_tokens == 1030, VT_COHERE_LIMIT);
    }
    auto & l = s.ledger;
    l.struct_size = sizeof(l); l.version = 1;
    l.backend = m.o.backend; l.quant_mode = m.o.quant_mode;
    l.storage_mode = m.o.backend == VT_COHERE_METAL ? 1 : 0;
    l.weight_payload = m.weight_payload; l.weight_bank = m.weight_bytes;
    l.phase = VT_COHERE_LOADED; l.upload_staging = m.upload_staging;
    s.sample();
    l.upload_staging = 0;
    l.phase = VT_COHERE_TOUCH;
    touch_weights(s);
    s.sample();
    for (uint32_t cycle = 0; cycle < cycles; ++cycle) {
        l.cycle = cycle;
        uint32_t frames = cycle % 2 == 0 ? m.o.max_frames : std::min(m.o.max_frames, 32u);
        uint32_t valid = frames > 1 ? frames - 1 : frames;
        const uint32_t layer = cycle % 4 < 2 ? 0 : std::min(m.c.encoder_layers-1, 3u);
        l.first_conv = l.depthwise_im2col = 0;
        {
            std::vector<float> mel(size_t(frames)*m.c.mel_bins);
            for (size_t i = 0; i < mel.size(); ++i) mel[i] = float(int(i % 29) - 14) / 31.0f;
            const uint64_t feature_bytes = mel.capacity()*sizeof(float);
            l.host_data = feature_bytes; l.phase = VT_COHERE_FRONTEND;
            auto hidden = subsample(s, mel.data(), frames, valid);
            l.host_data = feature_bytes + hidden.capacity()*sizeof(float); l.phase = VT_COHERE_ENCODER;
            hidden = encoder_block(s, hidden, layer);
            l.host_data = feature_bytes + hidden.capacity()*sizeof(float); l.phase = VT_COHERE_BRIDGE;
            hidden = bridge(s, hidden);
            l.host_data = feature_bytes + hidden.capacity()*sizeof(float); l.phase = VT_COHERE_CACHE;
            allocate_cache(s);
            fill_probe_cache(s);
            cross_cache(s, 0, hidden);
        }
        {
            std::vector<float> logits(m.c.vocab_size);
            l.host_data = logits.capacity()*sizeof(float); l.phase = VT_COHERE_FIRST_STEP;
            decode_layers(s, 0, logits.data(), 1);
            s.position = m.o.max_tokens - 1;
            l.phase = VT_COHERE_LAST_STEP;
            decode_layers(s, 0, logits.data(), 1);
        }
        ggml_backend_synchronize(m.backend);
        s.clear();
        l.host_data = 0; l.phase = VT_COHERE_RESET;
        s.sample();
    }
}
}
