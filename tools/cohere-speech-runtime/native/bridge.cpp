#include "internal.h"
#include "diagnostics.h"
#include "ggml-cpu.h"
#ifdef VT_COHERE_HAS_METAL
#include "ggml-metal.h"
#endif
#include <algorithm>
#include <cmath>
#include <cstring>
#include <limits>
#include <new>
#include <regex>
#include <set>
#include <cstdlib>

namespace cohere {
uint64_t Model::buffer_request(uint64_t bytes,size_t max_buffers) const {
    if(!hooks.admit || o.backend!=VT_COHERE_METAL)return bytes;
    require(max_buffers<=UINT64_MAX/hooks.page_bytes,VT_COHERE_LIMIT);
    const uint64_t padding=uint64_t(max_buffers)*(hooks.page_bytes-1);
    require(bytes<=UINT64_MAX-padding,VT_COHERE_LIMIT);
    return bytes+padding;
}
void Model::admit(uint32_t stage, uint64_t bytes) const {
    if (!hooks.admit || !bytes) return;
    const uint64_t page=hooks.page_bytes;
    require(bytes <= UINT64_MAX-(page-1),VT_COHERE_LIMIT);
    bytes=(bytes+page-1)&~(page-1);
    uint64_t available=0;
    const auto status=hooks.admit(hooks.user,stage,bytes,&available);
    if(status || available<bytes) {
        *hooks.failure={bytes,available,stage,0};
        throw Failure{status==VT_COHERE_CANCELLED?VT_COHERE_CANCELLED:VT_COHERE_MEMORY_REFUSED};
    }
}
Event::Event(const Model & model,uint32_t kind,bool active):m(model),stage(kind),enabled(active) {
    if(enabled&&m.hooks.event)m.hooks.event(m.hooks.user,stage,1);
}
Event::~Event(){if(enabled&&!complete && m.hooks.event)m.hooks.event(m.hooks.user,stage,3);}
void Event::finish(){complete=true;if(enabled&&m.hooks.event)m.hooks.event(m.hooks.user,stage,2);}
Context::Context(size_t bytes) {
    ptr = ggml_init({bytes, nullptr, true});
    require(ptr != nullptr, VT_COHERE_MEMORY);
}
Context::~Context() { if (ptr) ggml_free(ptr); }
Buffer::~Buffer() { clear(); }
void Buffer::clear() {
    if (ptr) ggml_backend_buffer_free(ptr);
    ptr = nullptr;
}
Model::~Model() {
    weights.clear();
    ctx.reset();
    if (backend) ggml_backend_free(backend);
}
Tensor Model::at(const std::string & name) const {
    auto it = tensors.find(name);
    require(it != tensors.end(), VT_COHERE_TENSOR);
    return it->second;
}
void Session::check() const {
    require(!cancelled.load(std::memory_order_acquire) && !cancel_requested(cancel_word), VT_COHERE_CANCELLED);
}
void Session::clear() {
    greedy_generated=greedy_limit=greedy_eos=0;greedy_pending=0;greedy_generation=0;
    greedy_active=greedy_terminal=false;greedy_stats={};
    encoder_checkpoints.clear();encoder_stats={};
#ifdef GGML_METAL_CB_PROFILE
    encoder_layout_sites.clear();
    decoder_partition_sites.clear();
#endif
    ready = false;
    frames = position = 0;
    // Cached verifier graphs view the KV tensors released below.
    verify_cache.clear();
    cache.clear();
    cache_buffer.clear();
    cache_ctx.reset();
    self_buffer.clear();
    self_ctx.reset();
    self_capacity = 0;
    scratch_bytes = largest_dequant = 0;
}

ggml_type dtype(uint32_t t) {
    switch (t) {
        case VT_COHERE_F32: return GGML_TYPE_F32;
        case VT_COHERE_F16: return GGML_TYPE_F16;
        case VT_COHERE_BF16: return GGML_TYPE_BF16;
        case VT_COHERE_Q8_0: return GGML_TYPE_Q8_0;
        case VT_COHERE_Q4_0: return GGML_TYPE_Q4_0;
        case VT_COHERE_Q4_K: return GGML_TYPE_Q4_K;
        case VT_COHERE_Q5_K: return GGML_TYPE_Q5_K;
        default: throw Failure{VT_COHERE_UNSUPPORTED};
    }
}

void validate_config(const vt_cohere_config & c, const vt_cohere_options & o) {
    require(c.struct_size == sizeof(c) && c.version == 1);
    require(o.struct_size == sizeof(o) && o.version == 1);
    require(c.encoder_hidden > 0 && c.encoder_hidden <= 4096);
    require(c.decoder_hidden > 0 && c.decoder_hidden <= 4096);
    require(c.encoder_layers > 0 && c.encoder_layers <= 64);
    require(c.decoder_layers > 0 && c.decoder_layers <= 32);
    require(c.encoder_heads > 0 && c.encoder_heads <= 64);
    require(c.decoder_heads > 0 && c.decoder_heads <= 64);
    require(c.decoder_kv_heads > 0 && c.decoder_kv_heads <= c.decoder_heads);
    require(c.encoder_hidden % c.encoder_heads == 0);
    require((c.encoder_hidden / c.encoder_heads) % 2 == 0);
    require(c.decoder_heads % c.decoder_kv_heads == 0);
    require(c.decoder_head_dim > 0 && c.decoder_head_dim <= 512 &&
            c.decoder_head_dim % 2 == 0);
    require(c.decoder_hidden == c.decoder_heads * c.decoder_head_dim);
    require(c.encoder_ff > 0 && c.encoder_ff <= 16384);
    require(c.decoder_ff > 0 && c.decoder_ff <= 16384);
    require(c.vocab_size > 0 && c.vocab_size <= 262144);
    require(c.mel_bins > 0 && c.mel_bins <= 256);
    require(c.subsampling_channels > 0 && c.subsampling_channels <= 512);
    require(c.subsampling_stages > 0 && c.subsampling_stages <= 3);
    require(c.subsampling_stride == 2 && c.subsampling_kernel == 3);
    require(c.mel_bins % (1u << c.subsampling_stages) == 0);
    require(c.convolution_kernel > 0 && c.convolution_kernel <= 31 &&
            c.convolution_kernel % 2 == 1);
    require(std::isfinite(c.encoder_epsilon) && c.encoder_epsilon > 0);
    require(std::isfinite(c.decoder_epsilon) && c.decoder_epsilon > 0);
    require(std::isfinite(c.rope_theta) && c.rope_theta > 1);
    require(o.backend <= VT_COHERE_METAL && o.quant_mode <= VT_COHERE_DEQUANT_F32);
    require(o.threads > 0 && o.threads <= 256);
    require(o.max_frames > 0 && o.max_frames <= 4096);
    require(o.max_tokens > 0 && o.max_tokens <= 4096);
    require(o.quant_mode != VT_COHERE_DEQUANT_F32 || o.max_dequant_tensor_bytes > 0);
}

std::map<std::string, Spec> schema(const vt_cohere_config & c) {
    std::map<std::string, Spec> result;
    auto add = [&](const std::string & n, std::vector<uint64_t> s, bool matrix = false) {
        result.emplace(n, Spec{std::move(s), matrix});
    };
    auto norm = [&](const std::string & n, uint32_t d) { add(n + ".weight", {d}); };
    auto linear = [&](const std::string & n, uint32_t in, uint32_t out, bool bias) {
        add(n + ".weight", {out, in}, true);
        if (bias) add(n + ".bias", {out});
    };
    auto ffn = [&](const std::string & n, uint32_t h, uint32_t f, bool bias) {
        linear(n + ".gate_proj", h, f, bias);
        linear(n + ".up_proj", h, f, bias);
        linear(n + ".down_proj", f, h, bias);
    };
    auto attn = [&](const std::string & n, uint32_t h, uint32_t heads,
                    uint32_t kv, uint32_t d, bool out_bias) {
        linear(n + ".q_proj", h, heads*d, false);
        linear(n + ".k_proj", h, kv*d, false);
        linear(n + ".v_proj", h, kv*d, false);
        linear(n + ".o_proj", heads*d, h, out_bias);
        norm(n + ".q_norm", d);
        norm(n + ".k_norm", d);
    };
    const std::string sub = "model.encoder.subsampler.";
    auto subconv = [&](uint32_t i, uint32_t in, uint32_t kernel) {
        const auto n = sub + "layers." + std::to_string(i);
        add(n + ".weight", {c.subsampling_channels, in, kernel, kernel});
        add(n + ".bias", {c.subsampling_channels});
    };
    subconv(0, 1, c.subsampling_kernel);
    for (uint32_t i = 1; i < c.subsampling_stages; ++i) {
        subconv(3*i-1, 1, c.subsampling_kernel);
        subconv(3*i, c.subsampling_channels, 1);
    }
    linear(sub + "linear", c.subsampling_channels *
           (c.mel_bins >> c.subsampling_stages), c.encoder_hidden, true);
    for (uint32_t i = 0; i < c.encoder_layers; ++i) {
        const auto n = "model.encoder.layers." + std::to_string(i) + ".";
        ffn(n + "feed_forward1", c.encoder_hidden, c.encoder_ff, true);
        ffn(n + "feed_forward2", c.encoder_hidden, c.encoder_ff, true);
        for (const char * part : {"norm_feed_forward1", "norm_self_att",
                                 "norm_conv", "norm_feed_forward2"}) {
            norm(n + part, c.encoder_hidden);
        }
        attn(n + "self_attn", c.encoder_hidden, c.encoder_heads, c.encoder_heads,
             c.encoder_hidden / c.encoder_heads, true);
        add(n + "conv.pointwise_conv1.weight", {2*c.encoder_hidden, c.encoder_hidden, 1}, true);
        add(n + "conv.pointwise_conv1.bias", {2*c.encoder_hidden});
        add(n + "conv.depthwise_conv.weight", {c.encoder_hidden, 1, c.convolution_kernel});
        add(n + "conv.depthwise_conv.bias", {c.encoder_hidden});
        add(n + "conv.pointwise_conv2.weight", {c.encoder_hidden, c.encoder_hidden, 1}, true);
        add(n + "conv.pointwise_conv2.bias", {c.encoder_hidden});
        for (const char * part : {"weight", "bias", "running_mean", "running_var"}) {
            add(n + "conv.norm." + part, {c.encoder_hidden});
        }
    }
    norm("model.encoder.out_norm", c.encoder_hidden);
    linear("model.multi_modal_projector.linear", c.encoder_hidden, c.decoder_hidden, false);
    add("model.decoder.embed_tokens.weight", {c.vocab_size, c.decoder_hidden}, true);
    for (uint32_t i = 0; i < c.decoder_layers; ++i) {
        const auto n = "model.decoder.layers." + std::to_string(i) + ".";
        attn(n + "self_attn", c.decoder_hidden, c.decoder_heads, c.decoder_kv_heads,
             c.decoder_head_dim, false);
        attn(n + "encoder_attn", c.decoder_hidden, c.decoder_heads, c.decoder_heads,
             c.decoder_head_dim, false);
        for (const char * part : {"input_layernorm", "post_attention_layernorm", "final_layernorm"}) {
            norm(n + part, c.decoder_hidden);
        }
        ffn(n + "mlp", c.decoder_hidden, c.decoder_ff, false);
    }
    norm("model.decoder.norm", c.decoder_hidden);
    return result;
}

std::string original_name(std::string name) {
    if (name.rfind("aux_ctc.", 0) == 0) return name;
    if (name == "preprocessor.featurizer.fb" || name == "preprocessor.featurizer.window") return name;
    require(name.rfind("model.", 0) == 0, VT_COHERE_TENSOR);
    name.erase(0, 6);
    const std::pair<const char *, const char *> rules[] = {
        {"encoder\\.subsampler\\.layers\\.", "encoder.pre_encode.conv."},
        {"encoder\\.subsampler\\.linear\\.", "encoder.pre_encode.out."},
        {"encoder\\.out_norm\\.", "encoder.final_norm."},
        {"(encoder\\..+\\.self_attn)\\.q_proj", "$1.linear_q"},
        {"(encoder\\..+\\.self_attn)\\.k_proj", "$1.linear_k"},
        {"(encoder\\..+\\.self_attn)\\.v_proj", "$1.linear_v"},
        {"(encoder\\..+\\.self_attn)\\.o_proj", "$1.linear_out"},
        {"\\.conv\\.norm\\.", ".conv.batch_norm."},
        {"decoder\\.embed_tokens", "transf_decoder._decoder.embedding.token_embedding"},
        {"multi_modal_projector\\.linear", "transf_decoder._decoder.encoder_bridge"},
        {"decoder\\.norm\\.", "transf_decoder._decoder.final_norm."},
        {"decoder\\.layers\\.(\\d+)\\.input_layernorm", "decoder.layers.$1.self_norm"},
        {"decoder\\.layers\\.(\\d+)\\.self_attn", "decoder.layers.$1.self_attention"},
        {"decoder\\.layers\\.(\\d+)\\.post_attention_layernorm", "decoder.layers.$1.cross_norm"},
        {"decoder\\.layers\\.(\\d+)\\.encoder_attn", "decoder.layers.$1.cross_attention"},
        {"decoder\\.layers\\.(\\d+)\\.final_layernorm", "decoder.layers.$1.ffn_norm"},
        {"decoder\\.layers\\.(\\d+)\\.mlp\\.", "decoder.layers.$1.ffn."},
        {"^decoder\\.layers", "transf_decoder._decoder.layers"}
    };
    for (const auto & rule : rules)
        name = std::regex_replace(name, std::regex(rule.first), rule.second);
    return name;
}

static void quiet(ggml_log_level, const char *, void *) {}

bool nano_aux_profile(const vt_cohere_config & c) {
    return c.encoder_hidden==768 && c.encoder_layers==24 && c.encoder_heads==8 && c.encoder_ff==2304 &&
           c.decoder_hidden==1024 && c.decoder_layers==4 && c.decoder_heads==8 && c.decoder_kv_heads==4 &&
           c.decoder_head_dim==128 && c.decoder_ff==3072 && c.vocab_size==16384 && c.mel_bins==128 &&
           c.subsampling_channels==256 && c.subsampling_stages==3 && c.subsampling_kernel==3 &&
           c.subsampling_stride==2 && c.convolution_kernel==9 && c.encoder_epsilon==2.44140625e-10f &&
           c.decoder_epsilon==2.44140625e-10f && c.rope_theta==10000.0f;
}
void auxiliary_schema(std::map<std::string, Spec> & out, const vt_cohere_config & c) {
    require(nano_aux_profile(c) || (c.encoder_hidden == 1280 && c.encoder_layers == 48 && c.decoder_layers == 8),
            VT_COHERE_UNSUPPORTED);
    auto add = [&](const std::string & n, std::vector<uint64_t> shape) {
        out.emplace("aux_ctc." + n, Spec{std::move(shape), false});
    };
    add("heads.8.net.1.weight", {14965,c.encoder_hidden}); add("heads.8.net.1.bias", {14965});
    const std::string p = "boundary_head.";
    add(p+"enc_proj.weight", {256,c.encoder_hidden}); add(p+"enc_proj.bias", {256});
    add(p+"mel_proj.weight", {256,128,5}); add(p+"mel_proj.bias", {256});
    add(p+"sub", {8,256});
    for (uint32_t i=0;i<4;++i) {
        const auto b=p+"blocks."+std::to_string(i)+".";
        add(b+"conv.weight", {256,256,5}); add(b+"conv.bias", {256});
        add(b+"norm.weight", {256}); add(b+"norm.bias", {256});
        add(b+"pw.weight", {256,256}); add(b+"pw.bias", {256});
    }
    add(p+"out.weight", {2,256}); add(p+"out.bias", {2});
}

static void check_values(const void * data, size_t bytes, bool nonnegative) {
    for (size_t j = 0; j < bytes; j += sizeof(float)) {
        float value;
        std::memcpy(&value, static_cast<const uint8_t *>(data) + j, sizeof(value));
        require(std::isfinite(value) && (!nonnegative || value >= 0), VT_COHERE_TENSOR);
    }
}

void validate_aux_payload(ggml_type type, const void * data, size_t bytes) {
    if (type==GGML_TYPE_F32) { check_values(data,bytes,false); return; }
    require(type==GGML_TYPE_F16 && bytes%sizeof(ggml_fp16_t)==0,VT_COHERE_TENSOR);
    for(size_t off=0;off<bytes;off+=sizeof(ggml_fp16_t)) {
        ggml_fp16_t value;
        std::memcpy(&value,static_cast<const uint8_t *>(data)+off,sizeof(value));
        require(std::isfinite(ggml_fp16_to_fp32(value)),VT_COHERE_TENSOR);
    }
}

static std::shared_ptr<Model> load(const vt_cohere_config & c, const vt_cohere_options & o,
                                   const vt_cohere_tensor * data, size_t count,
                                   vt_cohere_read_fn reader = nullptr, void * user = nullptr,
                                   const vt_cohere_runtime_hooks * hooks = nullptr) {
    validate_config(c, o);
    require(data && count > 0 && count <= 10000);
    static std::once_flag logs;
    std::call_once(logs, [] { ggml_log_set(quiet, nullptr); });
    auto expected = schema(c);
    bool with_aux = false;
    for (size_t i=0; reader && i<count; ++i) {
        require(data[i].name && data[i].name_len>0 && data[i].name_len<=256, VT_COHERE_TENSOR);
        const std::string name(data[i].name,data[i].name_len);
        with_aux |= name.rfind("aux_ctc.",0)==0;
    }
    if (with_aux) {
        bool k_matrix=false;
        for (size_t i=0;i<count;++i) k_matrix |= data[i].dtype==VT_COHERE_Q4_K || data[i].dtype==VT_COHERE_Q5_K;
        require(nano_aux_profile(c) || k_matrix,VT_COHERE_TENSOR);
    }
    if (reader) {
        expected.emplace("preprocessor.featurizer.fb", Spec{{1, c.mel_bins, 257}, false});
        expected.emplace("preprocessor.featurizer.window", Spec{{400}, false});
        if (with_aux) auxiliary_schema(expected,c);
        require(count == expected.size(), VT_COHERE_TENSOR);
    }
    std::set<std::string> original_names;
    for (const auto & item : expected) original_names.insert(original_name(item.first));
    std::map<std::string, const vt_cohere_tensor *> supplied;
    for (size_t i = 0; i < count; ++i) {
        const auto & t = data[i];
        require(t.struct_size == sizeof(t) && t.version == 1, VT_COHERE_TENSOR);
        if (reader) require(!t.data, VT_COHERE_TENSOR);
        require(t.name && t.name_len > 0 && t.name_len <= 256, VT_COHERE_TENSOR);
        std::string name(t.name, t.name_len);
        require(name.find('\0') == std::string::npos, VT_COHERE_TENSOR);
        require(supplied.emplace(name, &t).second, VT_COHERE_TENSOR);
        if (!original_names.count(name)) {
            require(!reader, VT_COHERE_TENSOR);
            require(name.rfind("aux_ctc.", 0) == 0 ||
                    name == "preprocessor.featurizer.fb" ||
                    name == "preprocessor.featurizer.window" ||
                    (name.size() > 20 && name.substr(name.size()-20) == ".num_batches_tracked"),
                    VT_COHERE_TENSOR);
        }
    }
    auto m = std::make_shared<Model>();
    m->c = c;
    m->o = o;
    if(hooks)m->hooks=*hooks;
    m->admit(VT_COHERE_MEM_METADATA,(expected.size()+16)*ggml_tensor_overhead());
    m->ctx = std::make_unique<Context>((expected.size()+16)*ggml_tensor_overhead());
    struct Upload { Tensor tensor; size_t index; bool validate, nonnegative, auxiliary; };
    std::vector<Upload> uploads;
    size_t largest = 0;
    for (const auto & item : expected) {
        const auto it = supplied.find(original_name(item.first));
        require(it != supplied.end(), VT_COHERE_TENSOR);
        const auto & t = *it->second;
        const auto & spec = item.second;
        const bool pointwise_view = spec.matrix && spec.shape.size() == 3 &&
                                    spec.shape[2] == 1 && t.rank == 2;
        const bool frontend_view = item.first == "preprocessor.featurizer.fb" && t.rank == 2;
        require((t.rank == spec.shape.size() || pointwise_view || frontend_view) && (reader || t.data), VT_COHERE_TENSOR);
        const auto type = dtype(t.dtype);
        int64_t ne[4] = {1,1,1,1};
        for (uint32_t j = 0; j < t.rank; ++j) {
            require(t.shape[j] == spec.shape[j+(frontend_view ? 1 : 0)], VT_COHERE_TENSOR);
            ne[t.rank-1-j] = int64_t(t.shape[j]);
        }
        if (ggml_is_quantized(type)) require(spec.matrix && t.rank == 2, VT_COHERE_TENSOR);
        if (item.first.rfind("aux_ctc.",0)==0)
            require(type == (item.first == "aux_ctc.heads.8.net.1.weight" ? GGML_TYPE_F16 : GGML_TYPE_F32), VT_COHERE_TENSOR);
        const bool check_f32 = t.rank == 1 || item.first == "preprocessor.featurizer.fb";
        if (check_f32) require(type == GGML_TYPE_F32, VT_COHERE_TENSOR);
        require(ne[0] % ggml_blck_size(type) == 0, VT_COHERE_TENSOR);
        size_t bytes = ggml_row_size(type, ne[0]);
        for (uint32_t j = 1; j < t.rank; ++j) {
            require(bytes <= std::numeric_limits<size_t>::max()/size_t(ne[j]), VT_COHERE_LIMIT);
            bytes *= size_t(ne[j]);
        }
        require(bytes == t.data_bytes, VT_COHERE_TENSOR);
        const bool nonnegative = item.first.find(".running_var") != std::string::npos;
        if (!reader && check_f32) check_values(t.data, bytes, nonnegative);
        if ((ggml_is_quantized(type) || type == GGML_TYPE_BF16) &&
            o.quant_mode == VT_COHERE_DEQUANT_F32) {
            const uint64_t expanded = uint64_t(ne[0])*ne[1]*ne[2]*ne[3]*sizeof(float);
            require(expanded <= o.max_dequant_tensor_bytes, VT_COHERE_LIMIT);
        }
        auto tensor = ggml_new_tensor(*m->ctx, type, int(t.rank), ne);
        m->tensors.emplace(item.first, tensor);
        uploads.push_back({tensor, size_t(&t-data), check_f32, nonnegative,item.first.rfind("aux_ctc.",0)==0});
        largest = std::max(largest, bytes);
        m->weight_payload += bytes;
    }
    {
    Event event(*m,VT_COHERE_EVENT_BACKEND);
    if (o.backend == VT_COHERE_CPU) {
        m->backend = ggml_backend_cpu_init();
        require(m->backend != nullptr, VT_COHERE_MEMORY);
        ggml_backend_cpu_set_n_threads(m->backend, int(o.threads));
    } else {
#ifdef VT_COHERE_HAS_METAL
        m->calibration_baseline_policy=std::getenv("GGML_METAL_TENSOR_DISABLE")&&!std::getenv("GGML_METAL_TENSOR_ENABLE");
        m->backend = ggml_backend_metal_init();
        require(m->backend != nullptr, VT_COHERE_UNSUPPORTED);
#else
        throw Failure{VT_COHERE_UNSUPPORTED};
#endif
    }
    event.finish();
    }
    if (reader && o.backend == VT_COHERE_METAL) {
        const auto buft = ggml_backend_get_default_buffer_type(m->backend);
        require(std::strcmp(ggml_backend_buft_name(buft), "MTL0") == 0, VT_COHERE_UNSUPPORTED);
    }
    const auto required=ggml_backend_alloc_ctx_tensors_from_buft_size(*m->ctx,ggml_backend_get_default_buffer_type(m->backend));
    require(required>0,VT_COHERE_MEMORY);
    m->admit(VT_COHERE_MEM_WEIGHTS,m->buffer_request(required,expected.size())+std::min(largest,size_t(256*1024)));
    Event upload_event(*m,VT_COHERE_EVENT_UPLOAD);
    m->weights.ptr = ggml_backend_alloc_ctx_tensors(*m->ctx, m->backend);
    require(m->weights.ptr != nullptr, VT_COHERE_MEMORY);
    ggml_backend_buffer_set_usage(m->weights.ptr, GGML_BACKEND_BUFFER_USAGE_WEIGHTS);
    m->weight_bytes = ggml_backend_buffer_get_size(m->weights.ptr);
    std::vector<uint8_t> staging;
    if (reader) {
        staging.resize(std::min(largest, size_t(256 * 1024)));
        m->upload_staging = staging.capacity();
        ggml_backend_buffer_clear(m->weights.ptr, 0);
    }
    for (const auto & upload : uploads) {
        const auto & t = data[upload.index];
        if (!reader) {
            ggml_backend_tensor_set(upload.tensor, t.data, 0, t.data_bytes);
            continue;
        }
        const size_t block = ggml_type_size(upload.tensor->type);
        const size_t step = staging.size() / block * block;
        require(step != 0, VT_COHERE_LIMIT);
        for (size_t off = 0; off < t.data_bytes;) {
            const auto n = std::min(step, t.data_bytes - off);
            const int32_t status = reader(user, upload.index, off, staging.data(), n);
            require(status == VT_COHERE_OK, status == VT_COHERE_CANCELLED ? status : int32_t(VT_COHERE_READ));
            if (upload.validate) check_values(staging.data(), n, upload.nonnegative);
            if (upload.auxiliary) validate_aux_payload(upload.tensor->type,staging.data(),n);
            ggml_backend_tensor_set(upload.tensor, staging.data(), off, n);
            off += n;
        }
    }
    upload_event.finish();
    return m;
}

template<class F> static int32_t boundary(F && f) noexcept {
    try { f(); return VT_COHERE_OK; }
    catch (const Failure & e) { return e.code; }
    catch (const std::bad_alloc &) { return VT_COHERE_MEMORY; }
    catch (...) { return VT_COHERE_COMPUTE; }
}
}

extern "C" {
int32_t vt_cohere_model_create(const vt_cohere_config * c, const vt_cohere_options * o,
                              const vt_cohere_tensor * tensors, size_t count, vt_cohere_model ** out) {
    if (out) *out = nullptr;
    return cohere::boundary([&] {
        cohere::require(c && o && out);
        auto value = cohere::load(*c, *o, tensors, count);
        *out = new vt_cohere_model{std::move(value)};
    });
}
void vt_cohere_model_free(vt_cohere_model * m) { delete m; }
int32_t vt_cohere_model_create_streamed(const vt_cohere_config * c, const vt_cohere_options * o,
                                       const vt_cohere_tensor * descriptors, size_t count,
                                       vt_cohere_read_fn reader, void * user, vt_cohere_model ** out) {
    if (out) *out = nullptr;
    return cohere::boundary([&] {
        cohere::require(c && o && out && reader);
        auto value = cohere::load(*c, *o, descriptors, count, reader, user);
        *out = new vt_cohere_model{std::move(value)};
    });
}
int32_t vt_cohere_model_create_streamed_admitted(const vt_cohere_config * c,const vt_cohere_options * o,
                                               const vt_cohere_tensor * descriptors,size_t count,
                                               vt_cohere_read_fn reader,void * user,
                                               const vt_cohere_runtime_hooks * hooks,vt_cohere_model ** out) {
    if(out)*out=nullptr;
    return cohere::boundary([&] {
        cohere::require(c&&o&&reader&&out&&hooks&&hooks->struct_size==sizeof(*hooks)&&hooks->version==1&&
                        hooks->admit&&hooks->failure&&hooks->page_bytes>=1024&&hooks->page_bytes<=1024*1024&&
                        (hooks->page_bytes&(hooks->page_bytes-1))==0);
        *hooks->failure={};
        auto value=cohere::load(*c,*o,descriptors,count,reader,user,hooks);
        *out=new vt_cohere_model{std::move(value)};
    });
}
int32_t vt_cohere_probe_run(vt_cohere_model * m, uint32_t cycles, vt_cohere_observe_fn observer, void * user) {
    return vt_cohere_probe_run_memory(m, cycles, 0, observer, nullptr, user);
}
int32_t vt_cohere_probe_run_memory(vt_cohere_model * m, uint32_t cycles, uint64_t page_bytes,
                                   vt_cohere_observe_fn observer, vt_cohere_arena_fn arena, void * user) {
    return cohere::boundary([&] {
        cohere::require(m && observer && cycles >= 10 && cycles <= 100);
        cohere::require((!arena && page_bytes == 0) ||
                        (arena && page_bytes >= 1024 && page_bytes <= 1024*1024 &&
                         (page_bytes & (page_bytes-1)) == 0));
        auto & model = *m->value;
        std::lock_guard<std::mutex> lock(model.mutex);
        cohere::require(model.upload_staging && model.o.quant_mode == VT_COHERE_NATIVE_DOT,
                        VT_COHERE_UNSUPPORTED);
        cohere::Session session(m->value);
        session.observer = observer;
        session.observer_user = user;
        session.arena_observer = arena;
        session.os_page_bytes = size_t(page_bytes);
        cohere::probe(session, cycles);
    });
}
int32_t vt_cohere_session_create(vt_cohere_model * m, vt_cohere_session ** out) {
    if (out) *out = nullptr;
    return cohere::boundary([&] {
        cohere::require(m && out);
        *out = new vt_cohere_session{cohere::Session(m->value)};
    });
}
int32_t vt_cohere_session_create_experiment(vt_cohere_model * m, uint64_t page_bytes,
                                           vt_cohere_observe_fn observer, vt_cohere_arena_fn arena,
                                           void * user, vt_cohere_session ** out) {
    return vt_cohere_session_create_experiment_policy(m,page_bytes,observer,arena,user,VT_COHERE_RESIDENCY,out);
}
int32_t vt_cohere_session_create_experiment_policy(vt_cohere_model * m,uint64_t page_bytes,
                                                   vt_cohere_observe_fn observer,vt_cohere_arena_fn arena,
                                                   void *user,uint32_t policy,vt_cohere_session **out) {
    if (out) *out = nullptr;
    return cohere::boundary([&] {
        cohere::require(m && out && policy<=VT_COHERE_PROFILE && (policy!=VT_COHERE_RESIDENCY || observer));
        cohere::require(policy==VT_COHERE_RESIDENCY || (!arena && page_bytes==0));
        cohere::require((!arena && page_bytes == 0) ||
                        (arena && page_bytes >= 1024 && page_bytes <= 1024*1024 &&
                         (page_bytes & (page_bytes-1)) == 0));
        auto & model = *m->value;
        std::lock_guard<std::mutex> lock(model.mutex);
        cohere::require(model.upload_staging && model.o.quant_mode == VT_COHERE_NATIVE_DOT,
                        VT_COHERE_UNSUPPORTED);
        cohere::require(model.experiment_sessions < 4, VT_COHERE_LIMIT);
        if (model.c.encoder_layers == 48 && model.c.encoder_hidden == 1280)
            cohere::require(model.o.max_frames == 3501 &&
                            (model.o.max_tokens == 512 || model.o.max_tokens == 1030), VT_COHERE_LIMIT);
        auto p = std::unique_ptr<vt_cohere_session>(new vt_cohere_session{cohere::Session(m->value)});
        auto & s = p->value;
        s.experiment = true;
        s.diagnostic_policy = policy;
        s.observer = policy==VT_COHERE_RESIDENCY?observer:nullptr;
        s.observer_user = user;
        s.arena_observer = arena;
        s.os_page_bytes = size_t(page_bytes);
        s.ledger.struct_size = sizeof(s.ledger); s.ledger.version = 1;
        s.ledger.backend = model.o.backend; s.ledger.quant_mode = model.o.quant_mode;
        s.ledger.storage_mode = model.o.backend == VT_COHERE_METAL ? 1 : 0;
        s.ledger.weight_payload = model.weight_payload; s.ledger.weight_bank = model.weight_bytes;
        ++model.experiment_sessions;
        *out = p.release();
    });
}
int32_t vt_cohere_session_profile(vt_cohere_session *p,vt_cohere_profile *out,uint32_t reset) {
    return cohere::boundary([&] {
        cohere::require(p&&out&&out->struct_size==sizeof(*out)&&out->version==1&&reset<=1);
        auto &s=p->value;std::lock_guard<std::mutex> lock(s.model->mutex);
        *out=s.profile;out->struct_size=sizeof(*out);out->version=1;
        if(reset)s.profile={};
    });
}
int32_t vt_cohere_session_decoder_execution(vt_cohere_session * p,uint32_t mode) {
    return cohere::boundary([&] {
        cohere::require(p && mode<=VT_COHERE_DECODER_FAST);
        auto & s=p->value;std::lock_guard<std::mutex> lock(s.model->mutex);
        cohere::require(!s.ready && !s.failed && !s.position,VT_COHERE_STATE);
        s.decoder_execution=mode;
    });
}
int32_t vt_cohere_session_subsampler_execution(vt_cohere_session * p,uint32_t mode) {
    return cohere::boundary([&] {
        cohere::require(p && mode<=VT_COHERE_SUBSAMPLER_POINTWISE);
        auto & s=p->value;std::lock_guard<std::mutex> lock(s.model->mutex);
        cohere::require(!s.ready && !s.failed && !s.position,VT_COHERE_STATE);
        s.subsampler_execution=mode;
    });
}
int32_t vt_cohere_session_depthwise_execution(vt_cohere_session * p,uint32_t mode) {
    return cohere::boundary([&] {
        cohere::require(p && mode<=VT_COHERE_DEPTHWISE_DIRECT);
        auto & s=p->value;std::lock_guard<std::mutex> lock(s.model->mutex);
        cohere::require(!s.ready && !s.failed && !s.position,VT_COHERE_STATE);
        s.depthwise_execution=mode;
    });
}
int32_t vt_cohere_session_frontend_layout(vt_cohere_session * p,uint32_t mode) {
    return cohere::boundary([&] {
        cohere::require(p && mode<=VT_COHERE_FRONTEND_CHANNEL_FAST);
        auto & s=p->value;std::lock_guard<std::mutex> lock(s.model->mutex);
        cohere::require(!s.ready && !s.failed && !s.position,VT_COHERE_STATE);
        s.frontend_layout=mode;
    });
}
void vt_cohere_session_free(vt_cohere_session * s) {
    if (!s) return;
    auto model = s->value.model;
    std::lock_guard<std::mutex> lock(model->mutex);
    if (s->value.experiment) --model->experiment_sessions;
    delete s;
}
int32_t vt_cohere_session_reset(vt_cohere_session * p) {
    return cohere::boundary([&] {
        cohere::require(p);
        auto & s = p->value;
        std::lock_guard<std::mutex> lock(s.model->mutex);
        s.clear();
        s.failed = false;
        s.cancelled.store(false, std::memory_order_release);
        if (s.experiment) {
            ++s.ledger.cycle;
            s.ledger.phase = VT_COHERE_RESET;
            s.ledger.host_data = 0;
            s.ledger.reserved = 0;
            s.sample();
        }
    });
}
void vt_cohere_session_cancel(vt_cohere_session * p) {
    if (p) p->value.cancelled.store(true, std::memory_order_release);
}
int32_t vt_cohere_encode(vt_cohere_session * p, const float * mel, size_t count,
                        uint32_t frames, uint32_t valid) {
    return vt_cohere_debug_encode(p, mel, count, frames, valid, nullptr, 0, nullptr, 0);
}
int32_t vt_cohere_debug_encode(vt_cohere_session * p, const float * mel, size_t count,
                              uint32_t frames, uint32_t valid, float * final, size_t final_count,
                              float * projected, size_t projected_count) {
    return cohere::boundary([&] {
        cohere::require(p && mel && valid > 0 && valid <= frames);
        auto & s = p->value;
        std::lock_guard<std::mutex> lock(s.model->mutex);
        s.check();
        cohere::require(!s.ready && !s.failed, VT_COHERE_STATE);
        cohere::require(frames <= s.model->o.max_frames, VT_COHERE_LIMIT);
        cohere::require(count == size_t(frames)*s.model->c.mel_bins);
        const auto & c = s.model->c;
        cohere::require(s.experiment || !s.model->upload_staging || c.encoder_layers != 48 || c.encoder_hidden != 1280,
                        VT_COHERE_UNSUPPORTED);
        size_t scale = 1u << c.subsampling_stages;
        size_t rows = (valid + scale - 1) / scale;
        cohere::require(final_count == (final ? rows*c.encoder_hidden : 0));
        cohere::require(projected_count == (projected ? rows*c.decoder_hidden : 0));
        for (size_t i = 0; i < size_t(valid)*s.model->c.mel_bins; ++i)
            cohere::require(std::isfinite(mel[i]));
        try { cohere::Event event(*s.model,VT_COHERE_EVENT_ENCODE);cohere::encode(s, mel, frames, valid, final, projected);event.finish(); }
        catch (...) { s.failed = true; s.ready = false; throw; }
    });
}
int32_t vt_cohere_decode(vt_cohere_session * p, int32_t token, float * logits, size_t count) {
    return cohere::boundary([&] {
        cohere::require(p && logits);
        auto & s = p->value;
        std::lock_guard<std::mutex> lock(s.model->mutex);
        s.check();
        cohere::require(s.ready && !s.failed, VT_COHERE_STATE);
#ifdef GGML_METAL_CB_PROFILE
        cohere::require(!s.decoder_partition,VT_COHERE_STATE);
#endif
        cohere::require(!s.greedy_active&&!s.greedy_terminal,VT_COHERE_STATE);
        cohere::require(token >= 0 && uint32_t(token) < s.model->c.vocab_size);
        cohere::require(count == s.model->c.vocab_size);
        cohere::require(s.position < s.model->o.max_tokens, VT_COHERE_LIMIT);
        if (s.experiment) {
            s.ledger.phase = VT_COHERE_FIRST_STEP;
            s.ledger.host_data = count*sizeof(float);
        }
        try { cohere::Event event(*s.model,VT_COHERE_EVENT_DECODE);cohere::decode(s, token, logits);event.finish(); }
        catch (...) { s.failed = true; s.ready = false; throw; }
    });
}
int32_t vt_cohere_session_stats(vt_cohere_session * p, vt_cohere_stats * out) {
    return cohere::boundary([&] {
        cohere::require(p && out && out->struct_size == sizeof(*out) && out->version == 1);
        const auto & s = p->value;
        std::lock_guard<std::mutex> lock(s.model->mutex);
        out->backend = s.model->o.backend;
        out->quant_mode = s.model->o.quant_mode;
        out->weight_bytes = s.model->weight_bytes;
        out->cache_bytes = s.cache_bytes();
        out->scratch_bytes = s.scratch_bytes;
        out->largest_dequant_tensor_bytes = s.largest_dequant;
        out->encoded_frames = s.frames;
        out->decoded_tokens = s.position;
    });
}
}

#ifdef GGML_METAL_CB_PROFILE
extern "C" int32_t vt_cohere_cb_profile(vt_cohere_model *p,uint32_t action,uint32_t row,ggml_metal_cb_stats *out) {
    return cohere::boundary([&]{
        cohere::require(p && action<=3);auto &m=*p->value;std::lock_guard<std::mutex> lock(m.mutex);
        cohere::require(m.o.backend==VT_COHERE_METAL,VT_COHERE_UNSUPPORTED);
        bool ok=false;
        if(action<2){ok=ggml_backend_metal_cb_profile_enable(m.backend,action==1);if(ok)m.cb_profile=action==1;}
        else if(action==2)ok=ggml_backend_metal_cb_profile_reset(m.backend);
        else ok=out&&ggml_backend_metal_cb_profile_read(m.backend,row,out);
        cohere::require(ok,VT_COHERE_STATE);
    });
}
#endif

#ifdef GGML_METAL_CB_PROFILE
extern "C" int32_t vt_cohere_cb_groups(vt_cohere_model *p,uint32_t phase,uint32_t layer){
    return cohere::boundary([&]{cohere::require(p);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        cohere::require(m.o.backend==VT_COHERE_METAL,VT_COHERE_UNSUPPORTED);
        cohere::require(ggml_backend_metal_cb_profile_groups(m.backend,phase,layer),VT_COHERE_STATE);});
}
extern "C" int32_t vt_cohere_cb_group_count(vt_cohere_model *p,uint32_t *count){
    return cohere::boundary([&]{cohere::require(p&&count);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        cohere::require(m.o.backend==VT_COHERE_METAL,VT_COHERE_UNSUPPORTED);*count=ggml_backend_metal_cb_profile_group_count(m.backend);});
}
extern "C" int32_t vt_cohere_cb_group_read(vt_cohere_model *p,uint32_t i,ggml_metal_group_record *r){
    return cohere::boundary([&]{cohere::require(p&&r);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        cohere::require(m.o.backend==VT_COHERE_METAL,VT_COHERE_UNSUPPORTED);
        cohere::require(ggml_backend_metal_cb_profile_group_read(m.backend,i,r),VT_COHERE_STATE);});
}
#endif

#ifdef GGML_METAL_CB_PROFILE
extern "C" int32_t vt_cohere_dispatch_select(vt_cohere_model *p,uint32_t row) {
    return cohere::boundary([&]{cohere::require(p);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        cohere::require(m.o.backend==VT_COHERE_METAL&&ggml_backend_metal_dispatch_profile(m.backend,row),VT_COHERE_STATE);});
}
extern "C" int32_t vt_cohere_decoder_one_cb(vt_cohere_model *p,uint32_t enabled) {
    return cohere::boundary([&]{cohere::require(p&&enabled<=1);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        cohere::require(m.o.backend==VT_COHERE_METAL&&cohere::nano_aux_profile(m.c)&&ggml_backend_metal_cohere_one_cb(m.backend,enabled!=0),VT_COHERE_STATE);m.decoder_one_cb=enabled!=0;});
}
extern "C" int32_t vt_cohere_encoder_one_cb(vt_cohere_model *p,uint32_t enabled) {
    return cohere::boundary([&]{cohere::require(p&&enabled<=1);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        cohere::require(m.o.backend==VT_COHERE_METAL&&cohere::nano_aux_profile(m.c)&&(!enabled||!m.position_tracking),VT_COHERE_STATE);
        m.encoder_one_cb=enabled!=0;});
}
extern "C" int32_t vt_cohere_session_encoder_layout(vt_cohere_session *p,uint32_t mode) {
    return cohere::boundary([&]{cohere::require(p&&mode<=1);auto&s=p->value;std::lock_guard<std::mutex>lock(s.model->mutex);
        cohere::require(!s.ready&&!s.failed&&!s.position,VT_COHERE_STATE);
        cohere::require(!mode||(s.experiment&&cohere::nano_aux_profile(s.model->c)&&s.model->o.backend==VT_COHERE_METAL&&s.encoder_execution!=VT_COHERE_ENCODER_REFERENCE),VT_COHERE_UNSUPPORTED);
        s.encoder_layout=mode;});
}
extern "C" int32_t vt_cohere_session_decoder_partition(vt_cohere_session *p,uint32_t mode) {
    return cohere::boundary([&]{cohere::require(p&&mode<=2);auto&s=p->value;std::lock_guard<std::mutex>lock(s.model->mutex);
        cohere::require(!s.ready&&!s.failed&&!s.position,VT_COHERE_STATE);
        cohere::require(!mode||(s.experiment&&cohere::nano_aux_profile(s.model->c)&&s.model->o.backend==VT_COHERE_METAL&&s.greedy_policy==VT_COHERE_GREEDY_N8&&
            s.model->o.quant_mode==VT_COHERE_NATIVE_DOT&&!s.model->encoder_one_cb&&!s.model->decoder_one_cb&&!s.model->position_tracking),VT_COHERE_UNSUPPORTED);
        if(mode)for(uint32_t layer=0;layer<4;++layer)for(const auto name:{"self_attn.q_proj","self_attn.k_proj","self_attn.v_proj","self_attn.o_proj","encoder_attn.o_proj","mlp.gate_proj","mlp.up_proj","mlp.down_proj"}) {
            const auto weight=s.model->at("model.decoder.layers."+std::to_string(layer)+"."+name+".weight");
            cohere::require(weight->type==GGML_TYPE_Q4_K&&ggml_is_contiguous(weight),VT_COHERE_UNSUPPORTED);
        }
        if(mode==2)for(uint32_t layer=0;layer<4;++layer)for(const auto name:{"q_norm","k_norm"}) {
            const auto weight=s.model->at("model.decoder.layers."+std::to_string(layer)+".self_attn."+name+".weight");
            cohere::require(weight->type==GGML_TYPE_F32&&ggml_is_contiguous(weight)&&ggml_nelements(weight)==128,VT_COHERE_UNSUPPORTED);
        }
        s.decoder_partition=mode;});
}
extern "C" int32_t vt_cohere_dispatch_stats(vt_cohere_model *p,uint32_t row,ggml_metal_dispatch_stats *out) {
    return cohere::boundary([&]{cohere::require(p&&out);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        cohere::require(m.o.backend==VT_COHERE_METAL&&ggml_backend_metal_dispatch_stats(m.backend,row,out),VT_COHERE_STATE);});
}
extern "C" int32_t vt_cohere_dispatch_count(vt_cohere_model *p,uint32_t *out) {
    return cohere::boundary([&]{cohere::require(p&&out);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        cohere::require(m.o.backend==VT_COHERE_METAL,VT_COHERE_STATE);*out=ggml_backend_metal_dispatch_count(m.backend);});
}
extern "C" int32_t vt_cohere_dispatch_read(vt_cohere_model *p,uint32_t index,ggml_metal_dispatch_record *out) {
    return cohere::boundary([&]{cohere::require(p&&out);auto&m=*p->value;std::lock_guard<std::mutex>lock(m.mutex);
        cohere::require(m.o.backend==VT_COHERE_METAL&&ggml_backend_metal_dispatch_read(m.backend,index,out),VT_COHERE_STATE);});
}
#endif

extern "C" int32_t vt_cohere_session_encoder_execution(vt_cohere_session *p,uint32_t mode) {
    return cohere::boundary([&] {
        cohere::require(p && mode<=VT_COHERE_ENCODER_VALIDATE);
        auto &s=p->value;std::lock_guard<std::mutex> lock(s.model->mutex);
        cohere::require(!s.ready&&!s.failed&&!s.position,VT_COHERE_STATE);
#ifdef GGML_METAL_CB_PROFILE
        cohere::require(!s.encoder_layout||mode!=VT_COHERE_ENCODER_REFERENCE,VT_COHERE_STATE);
#endif
        if(mode) {
#ifndef VT_COHERE_RESIDENT_ENCODER
            throw cohere::Failure{VT_COHERE_UNSUPPORTED};
#else
            cohere::require(s.experiment && cohere::nano_aux_profile(s.model->c),VT_COHERE_UNSUPPORTED);
#endif
        }
        s.encoder_execution=mode;
    });
}

extern "C" int32_t vt_cohere_session_greedy_policy(vt_cohere_session *p,uint32_t mode) {
    return cohere::boundary([&] {
        cohere::require(p&&mode<=VT_COHERE_GREEDY_N8);auto &s=p->value;std::lock_guard<std::mutex> lock(s.model->mutex);
        cohere::require(!s.ready&&!s.failed&&!s.position&&!s.greedy_active&&!s.greedy_terminal,VT_COHERE_STATE);
#ifdef GGML_METAL_CB_PROFILE
        cohere::require(!s.decoder_partition||mode==VT_COHERE_GREEDY_N8,VT_COHERE_STATE);
#endif
        if(mode) {
#ifndef VT_COHERE_RESIDENT_ENCODER
            throw cohere::Failure{VT_COHERE_UNSUPPORTED};
#else
            cohere::require(s.experiment&&cohere::nano_aux_profile(s.model->c)&&s.model->o.max_tokens==512,VT_COHERE_UNSUPPORTED);
#endif
        }
        s.greedy_policy=mode;
    });
}
extern "C" int32_t vt_cohere_greedy_begin(vt_cohere_session *p,uint64_t generation,const int32_t *prompt,uint32_t count,
                                         uint32_t eos,uint32_t limit,vt_cohere_greedy_chunk *out) {
    return cohere::boundary([&] {
        cohere::require(p&&prompt&&out&&out->struct_size==sizeof(*out)&&out->version==1&&generation&&count==6&&limit>0&&limit<=506);
        auto &s=p->value;std::lock_guard<std::mutex> lock(s.model->mutex);s.check();
        cohere::require(s.greedy_policy==1&&s.ready&&!s.failed&&!s.position&&!s.greedy_active&&!s.greedy_terminal&&!s.greedy_generation,VT_COHERE_STATE);
        cohere::require(s.self_capacity==512&&eos<s.model->c.vocab_size,VT_COHERE_LIMIT);
        for(uint32_t i=0;i<count;++i)cohere::require(prompt[i]>=0&&uint32_t(prompt[i])<s.model->c.vocab_size);
        vt_cohere_greedy_chunk local{};
        try {cohere::greedy_chunk(s,generation,prompt,count,eos,limit,0,local);}
        catch(...){s.failed=true;s.ready=false;throw;}
        *out=local;
    });
}
extern "C" int32_t vt_cohere_greedy_next(vt_cohere_session *p,uint64_t generation,uint32_t requested,vt_cohere_greedy_chunk *out) {
    return cohere::boundary([&] {
        cohere::require(p&&out&&out->struct_size==sizeof(*out)&&out->version==1&&generation&&requested>=1&&requested<=8);
        auto &s=p->value;std::lock_guard<std::mutex> lock(s.model->mutex);
        cohere::require(s.greedy_generation==generation,VT_COHERE_STATE);s.check();
        cohere::require(s.greedy_policy==1&&s.ready&&!s.failed&&s.greedy_active&&!s.greedy_terminal,VT_COHERE_STATE);
        vt_cohere_greedy_chunk local{};
        try {cohere::greedy_chunk(s,generation,nullptr,0,s.greedy_eos,s.greedy_limit,requested,local);}
        catch(...){s.failed=true;s.ready=false;throw;}
        *out=local;
    });
}
extern "C" int32_t vt_cohere_session_greedy_stats(vt_cohere_session *p,vt_cohere_greedy_stats *out) {
    return cohere::boundary([&] {
        cohere::require(p&&out&&out->struct_size==sizeof(*out)&&out->version==1);auto &s=p->value;std::lock_guard<std::mutex> lock(s.model->mutex);
        *out=s.greedy_stats;out->struct_size=sizeof(*out);out->version=1;
    });
}
extern "C" int32_t vt_cohere_session_encoder_stats(vt_cohere_session *p,vt_cohere_encoder_stats *out) {
    return cohere::boundary([&] {
        cohere::require(p&&out&&out->struct_size==sizeof(*out)&&out->version==1);
        auto &s=p->value;std::lock_guard<std::mutex> lock(s.model->mutex);
        *out=s.encoder_stats;out->struct_size=sizeof(*out);out->version=1;
    });
}
extern "C" int32_t vt_cohere_session_encoder_checkpoint(vt_cohere_session *p,uint32_t index,float *out,size_t count) {
    return cohere::boundary([&] {
        cohere::require(p&&out);auto &s=p->value;std::lock_guard<std::mutex> lock(s.model->mutex);
        cohere::require(s.ready&&!s.failed&&s.encoder_execution==VT_COHERE_ENCODER_VALIDATE,VT_COHERE_STATE);
        cohere::require(index<s.encoder_checkpoints.size()&&count==s.encoder_checkpoints[index].size());
        std::memcpy(out,s.encoder_checkpoints[index].data(),count*4);
    });
}
