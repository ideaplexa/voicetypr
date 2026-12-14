#include "internal.h"
#include <algorithm>
#include <cstring>
#include <cstdio>
#include <vector>

namespace cohere {
Tensor finite_status(Graph &g,Tensor value) {
    require(value && value->type==GGML_TYPE_F32 && ggml_is_contiguous(value),VT_COHERE_TENSOR);
    Tensor args[]={value};
    return ggml_custom_4d(g.ctx,GGML_TYPE_I32,(ggml_nelements(value)+1023)/1024,1,1,1,args,1,nullptr,1,
                          const_cast<char *>("vt_cohere_finite_v1"));
}

void load_ctc_head(Session &s,const char *weights,const char *bias) {
    s.ctc_ctx=std::make_unique<Context>(4*ggml_tensor_overhead());
    s.ctc_w=ggml_new_tensor_2d(*s.ctc_ctx,GGML_TYPE_F16,1024,16385);s.ctc_b=ggml_new_tensor_1d(*s.ctc_ctx,GGML_TYPE_F32,16385);
    s.ctc_buffer.ptr=ggml_backend_alloc_ctx_tensors(*s.ctc_ctx,s.model->backend);require(s.ctc_buffer.ptr!=nullptr,VT_COHERE_MEMORY);
    for(auto pair:{std::make_pair(s.ctc_w,weights),std::make_pair(s.ctc_b,bias)}) {
        FILE *f=std::fopen(pair.second,"rb");require(f!=nullptr,VT_COHERE_READ);std::vector<uint8_t> bytes(ggml_nbytes(pair.first));
        const size_t got=std::fread(bytes.data(),1,bytes.size(),f);const bool eof=std::fgetc(f)==EOF;std::fclose(f);require(got==bytes.size()&&eof,VT_COHERE_READ);
        ggml_backend_tensor_set(pair.first,bytes.data(),0,bytes.size());
    }
}

void encode_resident(Session &s,const float *mel,uint32_t frames,uint32_t valid,float *final,float *projected) {
#ifndef VT_COHERE_RESIDENT_ENCODER
    (void)s;(void)mel;(void)frames;(void)valid;(void)final;(void)projected;
    throw Failure{VT_COHERE_UNSUPPORTED};
#else
    const auto &c=s.model->c;
    require(s.encoder_execution==VT_COHERE_ENCODER_RESIDENT || s.encoder_execution==VT_COHERE_ENCODER_VALIDATE);
    s.encoder_stats={sizeof(vt_cohere_encoder_stats),1,0,0,0,0,0,0};
    s.encoder_checkpoints.clear();
#ifdef GGML_METAL_CB_PROFILE
    s.encoder_layout_sites.clear();
#endif
    s.frames=(valid+(1u<<c.subsampling_stages)-1)/(1u<<c.subsampling_stages);
    allocate_cache(s);
    const size_t bound=1024+256*size_t(c.encoder_layers)+128*size_t(c.decoder_layers);
    size_t capacity=4096;while(capacity<bound)capacity*=2;
    require(capacity<=65536,VT_COHERE_LIMIT);
    Graph g(s,capacity);
#ifdef GGML_METAL_CB_PROFILE
    g.resident_encoder_graph=true;
    s.profile_phase=4;s.profile_layer=64;
#endif
    std::vector<Tensor> checkpoints,flags;
    uint64_t status_elements=0;
    auto checkpoint=[&](Tensor value) {
        checkpoints.push_back(value);auto flag=finite_status(g,value);flags.push_back(flag);
        status_elements+=ggml_nelements(flag);g.expand(flag);
        if(s.encoder_execution==VT_COHERE_ENCODER_VALIDATE)ggml_set_output(value);
    };
    auto x=g.input(GGML_TYPE_F32,{c.mel_bins,frames,1},mel,size_t(frames)*c.mel_bins*4,size_t(frames-valid)*c.mel_bins*4);
    x=g.subsample(x,valid);
    if(x->ne[1]!=s.frames)x=ggml_view_2d(g.ctx,x,x->ne[0],s.frames,x->nb[1],0);
    checkpoint(x);
#ifdef GGML_METAL_CB_PROFILE
    g.class_mark(UINT32_MAX,1);
#endif
    for(uint32_t i=0;i<c.encoder_layers;++i) {
        x=g.encoder_layer(x,i);checkpoint(x);
#ifdef GGML_METAL_CB_PROFILE
        g.class_mark(i,7);
#endif
    }
    auto normalized=g.norm(x,"model.encoder.out_norm",c.encoder_epsilon);
    if(final)checkpoint(normalized);
    auto projection=g.linear(normalized,"model.multi_modal_projector.linear");checkpoint(projection);
    for(uint32_t i=0;i<c.decoder_layers;++i) {
        const auto p="model.decoder.layers."+std::to_string(i)+".encoder_attn";
        auto k=g.head_norm(g.linear(projection,p+".k_proj"),p+".k_norm",c.decoder_heads,c.decoder_head_dim,c.decoder_epsilon);
        auto v=ggml_reshape_3d(g.ctx,g.linear(projection,p+".v_proj"),c.decoder_head_dim,c.decoder_heads,s.frames);
        g.expand(ggml_cpy(g.ctx,k,s.cache[i].cross_k));g.expand(ggml_cpy(g.ctx,v,s.cache[i].cross_v));
    }
#ifdef GGML_METAL_CB_PROFILE
    g.class_mark(UINT32_MAX,6);
#endif
    auto status=ggml_new_tensor_1d(g.ctx,GGML_TYPE_I32,int64_t(status_elements));
    size_t offset=0;
    for(auto flag:flags) {
        auto dest=ggml_view_1d(g.ctx,status,ggml_nelements(flag),offset);
        g.expand(ggml_cpy(g.ctx,flag,dest));offset+=ggml_nbytes(flag);
    }
    std::vector<Tensor> outputs{status};
    if(final)outputs.push_back(normalized);
    if(projected)outputs.push_back(projection);
    Tensor ctc=nullptr;
    Tensor ctc_i=nullptr,ctc_v=nullptr,ctc_blank=nullptr;
    if(s.ctc_w) {
        auto logits=ggml_add(g.ctx,ggml_mul_mat(g.ctx,s.ctc_w,projection),s.ctc_b);
        if(s.ctc_mode==2) {
            auto lsm=ggml_log(g.ctx,ggml_soft_max(g.ctx,logits));const int64_t T=lsm->ne[1];
            ctc_i=ggml_top_k(g.ctx,lsm,16);
            ctc_v=ggml_get_rows(g.ctx,ggml_reshape_3d(g.ctx,lsm,1,lsm->ne[0],T),ctc_i);
            ctc_blank=ggml_cont(g.ctx,ggml_view_2d(g.ctx,lsm,1,T,lsm->nb[1],size_t(16384)*4));
            outputs.push_back(ctc_i);outputs.push_back(ctc_v);outputs.push_back(ctc_blank);
        } else {ctc=ggml_argmax(g.ctx,logits);outputs.push_back(ctc);}
    }
    for(auto out:outputs){ggml_set_output(out);g.expand(out);}
#ifdef GGML_METAL_CB_PROFILE
    g.class_mark(UINT32_MAX,7);
#endif
    require(size_t(ggml_graph_n_nodes(g.graph))<capacity && size_t(ggml_graph_n_nodes(g.graph))<=bound,VT_COHERE_LIMIT);
    s.encoder_stats.nodes=uint32_t(ggml_graph_n_nodes(g.graph));
    s.encoder_stats.checkpoint_count=uint32_t(checkpoints.size());
    s.encoder_stats.metadata_bytes=ggml_get_mem_size(g.ctx);
    s.model->admit(VT_COHERE_MEM_HOST,status_elements*4);
    std::vector<int32_t> result(status_elements);
    s.encoder_stats.submission_calls=1;g.run(outputs);
    s.encoder_stats.arena_bytes=ggml_gallocr_get_buffer_size(g.allocator,0);
    ggml_backend_tensor_get(status,result.data(),0,result.size()*4);
    s.encoder_stats.status_read_bytes=result.size()*4;
    for(auto bad:result)require(bad==0,VT_COHERE_COMPUTE);
    std::vector<std::vector<float>> validation;
    if(s.encoder_execution==VT_COHERE_ENCODER_VALIDATE) {
        uint64_t retained=status_elements*4;
        for(auto value:checkpoints)retained+=ggml_nbytes(value);
        s.model->admit(VT_COHERE_MEM_HOST,retained);
        for(auto value:checkpoints)validation.push_back(g.read(value));
    }
    std::vector<float> final_values,projected_values;
    if(final)final_values=g.read(normalized);
    if(projected)projected_values=g.read(projection);
    if(ctc){s.ctc_frames.resize(size_t(ctc->ne[0]));ggml_backend_tensor_get(ctc,s.ctc_frames.data(),0,s.ctc_frames.size()*4);}
    if(ctc_i) {
        s.ctc_topi.resize(size_t(ggml_nelements(ctc_i)));s.ctc_topv.resize(size_t(ggml_nelements(ctc_v)));s.ctc_blank.resize(size_t(ggml_nelements(ctc_blank)));
        ggml_backend_tensor_get(ctc_i,s.ctc_topi.data(),0,s.ctc_topi.size()*4);ggml_backend_tensor_get(ctc_v,s.ctc_topv.data(),0,s.ctc_topv.size()*4);
        ggml_backend_tensor_get(ctc_blank,s.ctc_blank.data(),0,s.ctc_blank.size()*4);
    }
#ifdef GGML_METAL_CB_PROFILE
    std::vector<std::vector<float>> layout_sites;
    if(s.encoder_layout_capture) {
        uint64_t bytes=0;for(auto site:g.encoder_layout_sites)bytes+=ggml_nbytes(site);
        for(const auto &value:validation)bytes+=value.size()*sizeof(float);
        s.model->admit(VT_COHERE_MEM_HOST,bytes);
        for(auto site:g.encoder_layout_sites)layout_sites.push_back(g.read(site));
    }
#endif
    s.check();
    if(final)std::memcpy(final,final_values.data(),final_values.size()*4);
    if(projected)std::memcpy(projected,projected_values.data(),projected_values.size()*4);
    s.encoder_checkpoints=std::move(validation);
#ifdef GGML_METAL_CB_PROFILE
    s.encoder_layout_sites=std::move(layout_sites);
#endif
    s.ready=true;
#endif
}
}
