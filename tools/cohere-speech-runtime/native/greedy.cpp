#include "internal.h"
#include "verify-cache.h"
#include <algorithm>
#include <cstring>
#if defined(VT_COHERE_HAS_METAL) && defined(VT_COHERE_RESIDENT_ENCODER)
#include "ggml-metal.h"
#endif

static_assert(sizeof(vt_cohere_greedy_decision)==16,"decision ABI");
static_assert(sizeof(vt_cohere_greedy_chunk)==160,"chunk ABI");
static_assert(sizeof(vt_cohere_greedy_stats)==64,"stats ABI");

namespace cohere {
Tensor greedy_top2(Graph &g,Tensor logits) {
    Tensor args[]={logits};return ggml_custom_4d(g.ctx,GGML_TYPE_I32,4,1,1,1,args,1,nullptr,1,const_cast<char *>("vt_cohere_top2_v1"));
}
void greedy_chunk(Session &s,uint64_t generation,const int32_t *prompt,uint32_t prompt_count,
                  uint32_t eos,uint32_t limit,uint32_t requested,vt_cohere_greedy_chunk &result) {
    const bool begin=prompt!=nullptr;const uint32_t steps=begin?prompt_count:std::min({requested,limit-s.greedy_generated,s.self_capacity-s.position});
    require(steps>0 && steps<=8 && s.position+steps<=s.self_capacity,VT_COHERE_LIMIT);
    const size_t bound=512+steps*(128+256*size_t(s.model->c.decoder_layers));
    size_t capacity=4096;while(capacity<bound)capacity*=2;
    Graph g(s,capacity);
#ifdef GGML_METAL_CB_PROFILE
    g.greedy_decoder_graph=true;
    require(!s.decoder_partition||(!s.model->encoder_one_cb&&!s.model->decoder_one_cb&&!s.model->position_tracking),VT_COHERE_STATE);
    s.profile_phase=begin?9:7;s.profile_layer=64;
#endif
    std::vector<Tensor> decisions;
    Tensor next=nullptr;
    for(uint32_t step=0;step<steps;++step) {
#ifdef GGML_METAL_CB_PROFILE
        g.position_decision=begin?(step==5?1:0):s.greedy_generated+step+1;
#endif
        Tensor id;
        if(begin)id=g.input(GGML_TYPE_I32,{1},prompt+step,4);
        else if(step==0)id=g.input(GGML_TYPE_I32,{1},&s.greedy_pending,4);
        else id=next;
        auto x=ggml_get_rows(g.ctx,s.model->at("model.decoder.embed_tokens.weight"),id);
        for(uint32_t layer=0;layer<s.model->c.decoder_layers;++layer) {
            x=g.decoder_layer(x,layer,s.position+step);
#ifdef GGML_METAL_CB_PROFILE
            if(s.decoder_partition_capture){ggml_set_output(x);g.decoder_partition_sites.push_back(x);}
#endif
        }
        x=g.norm(x,"model.decoder.norm",s.model->c.decoder_epsilon);
        auto logits=ggml_mul_mat(g.ctx,g.weight("model.decoder.embed_tokens.weight",true),x);
#ifdef GGML_METAL_CB_PROFILE
        if(s.model->position_tracking&&s.model->position_mode<2&&(g.position_decision==1||g.position_decision==10||g.position_decision==30)) {g.position_layer=UINT32_MAX;g.position_tag(logits,2,0,10);}
#endif
        require(ggml_prec_set_acc(logits,GGML_PREC_F32),VT_COHERE_UNSUPPORTED);
#ifdef GGML_METAL_CB_PROFILE
        if(s.decoder_partition_capture)for(auto value:{x,logits}){ggml_set_output(value);g.decoder_partition_sites.push_back(value);}
#endif
        auto decision=greedy_top2(g,logits);decisions.push_back(decision);g.expand(decision);
        next=ggml_view_1d(g.ctx,decision,1,0);
    }
    auto records=ggml_new_tensor_2d(g.ctx,GGML_TYPE_I32,4,steps);
    for(uint32_t step=0;step<steps;++step)
        g.expand(ggml_cpy(g.ctx,decisions[step],ggml_view_1d(g.ctx,records,4,size_t(step)*16)));
    ggml_set_output(records);g.expand(records);
    require(size_t(ggml_graph_n_nodes(g.graph))<=bound,VT_COHERE_LIMIT);
    vt_cohere_greedy_stats stats{sizeof(vt_cohere_greedy_stats),1,uint32_t(ggml_graph_n_nodes(g.graph)),steps,0,0,generation,0,steps*16u,1,0};
    for(const auto &cache:s.cache)stats.self_cache_bytes+=ggml_nbytes(cache.self_k)+ggml_nbytes(cache.self_v);
    s.greedy_stats=stats;
    g.run({records});stats.arena_bytes=ggml_gallocr_get_buffer_size(g.allocator,0);
#ifdef GGML_METAL_CB_PROFILE
    std::vector<std::vector<float>> captured_sites;
    if(s.decoder_partition_capture) {
        uint64_t bytes=0;for(auto t:g.decoder_partition_sites)bytes+=ggml_nbytes(t);
        for(const auto &v:s.decoder_partition_sites)bytes+=v.size()*sizeof(float);
        s.model->admit(VT_COHERE_MEM_HOST,bytes);
        for(auto t:g.decoder_partition_sites)captured_sites.push_back(g.read(t));
    }
#endif
#if defined(VT_COHERE_HAS_METAL) && defined(VT_COHERE_RESIDENT_ENCODER)
    if(s.model->o.backend==VT_COHERE_METAL)require(ggml_backend_metal_cohere_completed_ok(s.model->backend),VT_COHERE_COMPUTE);
#endif
    int32_t raw[8][4]={};ggml_backend_tensor_get(records,raw,0,steps*16);
    vt_cohere_greedy_chunk local{};local.struct_size=sizeof(local);local.version=1;local.generation=generation;
    local.generated=s.greedy_generated;local.position=s.position;
    if(begin) {
        for(uint32_t step=0;step+1<steps;++step)require(raw[step][3]!=1,VT_COHERE_COMPUTE);
        local.position+=steps-1;
    }
    const uint32_t start=begin?steps-1:0;
    int32_t pending=s.greedy_pending;
    for(uint32_t step=start;step<steps;++step) {
        require(raw[step][3]==0,VT_COHERE_COMPUTE);
        require(raw[step][0]>=0&&uint32_t(raw[step][0])<s.model->c.vocab_size&&raw[step][1]>=0&&uint32_t(raw[step][1])<s.model->c.vocab_size,VT_COHERE_COMPUTE);
        auto &decision=local.decisions[local.count++];decision.token=uint32_t(raw[step][0]);decision.runner_up=uint32_t(raw[step][1]);
        std::memcpy(&decision.margin,&raw[step][2],4);
        ++local.position;++local.generated;pending=raw[step][0];
        if(decision.token==eos)local.stop=VT_COHERE_GREEDY_EOS;
        else if(local.generated==limit)local.stop=VT_COHERE_GREEDY_TOKEN_LIMIT;
        if(local.stop)break;
    }
    s.check();
    require(begin?!s.greedy_generation:s.greedy_generation==generation,VT_COHERE_STATE);
#ifdef GGML_METAL_CB_PROFILE
    for(auto &value:captured_sites)s.decoder_partition_sites.push_back(std::move(value));
#endif
    stats.committed_steps=local.position-s.position;
    s.position=local.position;s.greedy_generated=local.generated;s.greedy_pending=pending;
    s.greedy_generation=generation;s.greedy_eos=eos;s.greedy_limit=limit;
    s.greedy_terminal=local.stop!=0;s.greedy_active=!s.greedy_terminal;s.greedy_stats=stats;
    result=local;
}
#ifdef GGML_METAL_CB_PROFILE
void verify_positions(Session &s,const int32_t *tokens,uint32_t count,uint32_t serial,int32_t (*raw)[4],bool v2) {
    const uint32_t outputs=count*serial;
    require(s.decoder_partition==1&&!s.decoder_partition_capture&&count>=1&&count<=8&&serial>=1&&serial<=8&&(serial==1||count==1)&&
        s.position+outputs<=s.self_capacity,VT_COHERE_STATE);
    const size_t bound=512+outputs*(512+512*size_t(s.model->c.decoder_layers));
    size_t capacity=4096;while(capacity<bound)capacity*=2;
    Graph g(s,capacity);g.greedy_decoder_graph=true;g.verifier_v2=v2;s.profile_phase=7;s.profile_layer=64;
    std::vector<Tensor> decisions;
    for(uint32_t step=0;step<serial;++step) {
        auto id=g.input(GGML_TYPE_I32,{int64_t(count)},tokens+step,size_t(count)*4);
        auto x=ggml_get_rows(g.ctx,s.model->at("model.decoder.embed_tokens.weight"),id);
        for(uint32_t layer=0;layer<s.model->c.decoder_layers;++layer)x=g.verifier_layer(x,layer,s.position+step);
        x=g.norm(x,"model.decoder.norm",s.model->c.decoder_epsilon);
        if(v2) {
            Tensor args[]={g.decoder_group(x,{"model.decoder.embed_tokens"})[0]};
            auto decision=ggml_custom_4d(g.ctx,GGML_TYPE_I32,4,count,1,1,args,1,nullptr,1,const_cast<char *>("vt_cohere_top2_v1"));
            g.expand(decision);for(uint32_t j=0;j<count;++j)decisions.push_back(ggml_view_1d(g.ctx,decision,4,size_t(j)*16));
            continue;
        }
        for(uint32_t j=0;j<count;++j) {
            auto xj=count==1?x:ggml_view_2d(g.ctx,x,x->ne[0],1,x->nb[1],size_t(j)*x->nb[1]);
            auto logits=ggml_mul_mat(g.ctx,g.weight("model.decoder.embed_tokens.weight",true),xj);
            require(ggml_prec_set_acc(logits,GGML_PREC_F32),VT_COHERE_UNSUPPORTED);
            auto decision=greedy_top2(g,logits);decisions.push_back(decision);g.expand(decision);
        }
    }
    auto records=ggml_new_tensor_2d(g.ctx,GGML_TYPE_I32,4,outputs);
    for(uint32_t j=0;j<outputs;++j)g.expand(ggml_cpy(g.ctx,decisions[j],ggml_view_1d(g.ctx,records,4,size_t(j)*16)));
    ggml_set_output(records);g.expand(records);
    require(size_t(ggml_graph_n_nodes(g.graph))<=bound,VT_COHERE_LIMIT);
    g.run({records});
#if defined(VT_COHERE_HAS_METAL) && defined(VT_COHERE_RESIDENT_ENCODER)
    if(s.model->o.backend==VT_COHERE_METAL)require(ggml_backend_metal_cohere_completed_ok(s.model->backend),VT_COHERE_COMPUTE);
#endif
    ggml_backend_tensor_get(records,raw,0,size_t(outputs)*16);
    s.check();
}
struct VerifyEntry {
    std::unique_ptr<Graph> g;
    Tensor tokens=nullptr,positions=nullptr,tfirst=nullptr,records=nullptr;
    uint32_t k=0,span=0;
};
void verify_cached(Session &s,const int32_t *tokens,uint32_t count,int32_t (*raw)[4]) {
    require(s.decoder_partition==1&&!s.decoder_partition_capture&&count>=1&&count<=8&&s.position+count<=s.self_capacity&&
        !s.model->position_tracking&&!s.model->cb_profile,VT_COHERE_STATE);
    for(uint32_t j=0;j<count;++j)require(tokens[j]>=0&&uint32_t(tokens[j])<s.model->c.vocab_size,VT_COHERE_STATE);
    const uint32_t need=s.position+count,span=verify_span(need,s.self_capacity),tmin=verify_tmin(span);
    require(tmin<=s.position+1&&need<=span,VT_COHERE_STATE);
    int32_t pos[8],tf=int32_t(s.position)+1;for(uint32_t j=0;j<count;++j)pos[j]=int32_t(s.position+j);
    auto e=verify_find(s.verify_cache,count,span);
    try {
        if(!e) {
            verify_make_room(s.verify_cache);
            e=std::make_shared<VerifyEntry>();e->k=count;e->span=span;
            const size_t bound=512+count*(512+512*size_t(s.model->c.decoder_layers));
            size_t capacity=4096;while(capacity<bound)capacity*=2;
            e->g=std::make_unique<Graph>(s,capacity);auto &g=*e->g;g.greedy_decoder_graph=true;g.verifier_v2=true;s.profile_phase=7;s.profile_layer=64;
            e->tokens=g.input(GGML_TYPE_I32,{int64_t(count)},tokens,size_t(count)*4);
            e->positions=g.input(GGML_TYPE_I32,{int64_t(count)},pos,size_t(count)*4);
            e->tfirst=g.input(GGML_TYPE_I32,{1},&tf,4);
            auto x=ggml_get_rows(g.ctx,s.model->at("model.decoder.embed_tokens.weight"),e->tokens);
            for(uint32_t layer=0;layer<s.model->c.decoder_layers;++layer)x=g.verifier_chain_layer(x,layer,e->positions,e->tfirst,tmin,span);
            x=g.norm(x,"model.decoder.norm",s.model->c.decoder_epsilon);
            Tensor args[]={g.decoder_group(x,{"model.decoder.embed_tokens"})[0]};
            e->records=ggml_custom_4d(g.ctx,GGML_TYPE_I32,4,count,1,1,args,1,nullptr,1,const_cast<char *>("vt_cohere_top2_v1"));
            ggml_set_output(e->records);g.expand(e->records);
            require(size_t(ggml_graph_n_nodes(g.graph))<=bound,VT_COHERE_LIMIT);
            g.run({e->records});
            s.verify_cache.push_back(e);
        } else {
            for(auto &input:e->g->inputs) {
                if(input.first==e->tokens)std::memcpy(input.second.data(),tokens,size_t(count)*4);
                else if(input.first==e->positions)std::memcpy(input.second.data(),pos,size_t(count)*4);
                else if(input.first==e->tfirst)std::memcpy(input.second.data(),&tf,4);
            }
            e->g->rerun();
        }
#if defined(VT_COHERE_HAS_METAL) && defined(VT_COHERE_RESIDENT_ENCODER)
        if(s.model->o.backend==VT_COHERE_METAL)require(ggml_backend_metal_cohere_completed_ok(s.model->backend),VT_COHERE_COMPUTE);
#endif
    } catch(...) {
        // A graph that failed once is never reused.
        s.verify_cache.erase(std::remove(s.verify_cache.begin(),s.verify_cache.end(),e),s.verify_cache.end());
        throw;
    }
    ggml_backend_tensor_get(e->records,raw,0,size_t(count)*16);
    s.check();
}
void verify_chain(Session &s,int32_t anchor,const int32_t *guesses,uint32_t n_guess,const uint32_t *ks,uint32_t passes,int32_t (*raw)[4],int32_t (*states)[8]) {
    uint32_t total=0;for(uint32_t m=0;m<passes;++m){require(ks[m]>=1&&ks[m]<=8,VT_COHERE_STATE);total+=ks[m];}
    require(s.decoder_partition==1&&!s.decoder_partition_capture&&passes>=1&&passes<=8&&total<=32&&n_guess>=1&&n_guess<=64&&
        s.position+total<=s.self_capacity&&anchor>=0&&uint32_t(anchor)<s.model->c.vocab_size,VT_COHERE_STATE);
    for(uint32_t j=0;j<n_guess;++j)require(guesses[j]>=0&&uint32_t(guesses[j])<s.model->c.vocab_size,VT_COHERE_STATE);
    const size_t bound=512+total*(512+512*size_t(s.model->c.decoder_layers))+passes*64;
    size_t capacity=4096;while(capacity<bound)capacity*=2;
    Graph g(s,capacity);g.greedy_decoder_graph=true;g.verifier_v2=true;s.profile_phase=7;s.profile_layer=64;
    const int32_t start[8]={int32_t(s.position),1,anchor,0,int32_t(s.position),int32_t(s.greedy_eos),0,0};
    auto state=g.input(GGML_TYPE_I32,{8},start,32);
    auto guess=g.input(GGML_TYPE_I32,{int64_t(n_guess)},guesses,size_t(n_guess)*4);
    std::vector<Tensor> decisions,after;uint32_t reach=0;
    for(uint32_t m=0;m<passes;++m) {
        const uint32_t k=ks[m];
        Tensor sel_args[]={state,guess};
        auto sel=ggml_custom_4d(g.ctx,GGML_TYPE_I32,2*k+1,1,1,1,sel_args,2,nullptr,1,const_cast<char *>("vt_cohere_chain_select_v1"));
        auto tokens=ggml_view_1d(g.ctx,sel,k,0),positions=ggml_view_1d(g.ctx,sel,k,size_t(k)*4),tfirst=ggml_view_1d(g.ctx,sel,1,size_t(2*k)*4);
        auto x=ggml_get_rows(g.ctx,s.model->at("model.decoder.embed_tokens.weight"),tokens);
        for(uint32_t layer=0;layer<s.model->c.decoder_layers;++layer)x=g.verifier_chain_layer(x,layer,positions,tfirst,s.position+1,s.position+reach+k);
        x=g.norm(x,"model.decoder.norm",s.model->c.decoder_epsilon);
        Tensor args[]={g.decoder_group(x,{"model.decoder.embed_tokens"})[0]};
        auto decision=ggml_custom_4d(g.ctx,GGML_TYPE_I32,4,k,1,1,args,1,nullptr,1,const_cast<char *>("vt_cohere_top2_v1"));
        Tensor acc_args[]={state,sel,decision};
        state=ggml_custom_4d(g.ctx,GGML_TYPE_I32,8,1,1,1,acc_args,3,nullptr,1,const_cast<char *>("vt_cohere_chain_accept_v1"));
        g.expand(state);decisions.push_back(decision);after.push_back(state);reach+=k;
    }
    auto records=ggml_new_tensor_2d(g.ctx,GGML_TYPE_I32,4,total),trail=ggml_new_tensor_2d(g.ctx,GGML_TYPE_I32,8,passes);
    for(uint32_t m=0,off=0;m<passes;off+=ks[m],++m) {
        g.expand(ggml_cpy(g.ctx,decisions[m],ggml_view_1d(g.ctx,records,4*int64_t(ks[m]),size_t(off)*16)));
        g.expand(ggml_cpy(g.ctx,after[m],ggml_view_1d(g.ctx,trail,8,size_t(m)*32)));
    }
    ggml_set_output(records);ggml_set_output(trail);g.expand(records);g.expand(trail);
    require(size_t(ggml_graph_n_nodes(g.graph))<=bound,VT_COHERE_LIMIT);
    g.run({records,trail});
#if defined(VT_COHERE_HAS_METAL) && defined(VT_COHERE_RESIDENT_ENCODER)
    if(s.model->o.backend==VT_COHERE_METAL)require(ggml_backend_metal_cohere_completed_ok(s.model->backend),VT_COHERE_COMPUTE);
#endif
    ggml_backend_tensor_get(records,raw,0,size_t(total)*16);
    ggml_backend_tensor_get(trail,states,0,size_t(passes)*32);
    s.check();
}
#endif
}
