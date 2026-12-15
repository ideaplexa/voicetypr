#include "internal.h"
#include "pipeline.h"
#if defined(GGML_METAL_CB_PROFILE) && defined(VT_COHERE_HAS_METAL) && defined(VT_COHERE_RESIDENT_ENCODER)
#include "ggml-metal-pipeline.h"
#include "ggml-metal.h"
#include <algorithm>
#include <chrono>
#include <cstring>
#include <deque>
#include <cmath>

namespace {
using namespace cohere;
uint64_t clock_ns(){return uint64_t(std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now().time_since_epoch()).count());}
size_t control_context_bytes(Model &m){const size_t bytes=4*ggml_tensor_overhead();m.admit(VT_COHERE_MEM_METADATA,bytes);return bytes;}
struct Ticket {
    std::unique_ptr<Graph> graph;
    Tensor output=nullptr;
    ggml_metal_pipeline_ticket_t gpu=nullptr;
    uint32_t sequence=0,kind=0,steps=0,position=0;
    uint64_t arena=0,metadata=0,ticket_metadata=0;
    std::vector<Tensor> checkpoints;
    std::unique_ptr<Event> compute_event;
    ~Ticket(){if(gpu)ggml_backend_metal_pipeline_ticket_free(gpu);compute_event.reset();}
};
struct Run {
    Session &s;
    Context control_context;
    Buffer control_buffer;
    Tensor control;
    ggml_metal_pipeline_run_t gpu=nullptr;
    std::deque<std::unique_ptr<Ticket>> tickets;
    vt_cohere_pipeline_stats stats{};
    std::vector<std::pair<uint64_t,uint64_t>> intervals;
    uint64_t chain_start=0,arena_live=0,metadata_live=0,ticket_metadata_live=0;
    uint64_t chain_end=0;
    uint32_t submitted_next=0;
    explicit Run(Session &session,uint64_t generation,uint32_t eos,uint32_t limit):s(session),control_context(control_context_bytes(*session.model)) {
        stats.struct_size=sizeof(stats);stats.version=1;stats.generation=generation;stats.receipt_hash=14695981039346656037ull;
        control=ggml_new_tensor_1d(control_context,GGML_TYPE_I32,10);
        const auto control_type=ggml_backend_metal_pipeline_shared_type(s.model->backend);
        s.model->admit(VT_COHERE_MEM_ARENA,s.model->buffer_request(ggml_backend_buft_get_alloc_size(control_type,control),1));
        control_buffer.ptr=ggml_backend_alloc_ctx_tensors_from_buft(control_context,ggml_backend_metal_pipeline_shared_type(s.model->backend));
        require(control_buffer.ptr,VT_COHERE_MEMORY);
        ggml_metal_pipeline_control state{uint32_t(generation),uint32_t(generation>>32),0,0,0,0,0,eos,limit,0};
        ggml_backend_tensor_set(control,&state,0,sizeof(state));stats.control_bytes=ggml_backend_buffer_get_size(control_buffer.ptr);
        gpu=ggml_backend_metal_pipeline_create(s.model->backend,control);require(gpu,VT_COHERE_STATE);
    }
    ~Run(){tickets.clear();if(gpu)ggml_backend_metal_pipeline_free(gpu);}
    void prepare(Ticket &t) {
        auto &g=*t.graph;
        ggml_set_output(t.output);g.expand(t.output);
        require(ggml_graph_n_nodes(g.graph)<=16384,VT_COHERE_LIMIT);
        for(int i=0;i<ggml_graph_n_nodes(g.graph);++i)require(ggml_backend_supports_op(s.model->backend,ggml_graph_node(g.graph,i)),VT_COHERE_UNSUPPORTED);
        ggml_gallocr_free(g.allocator);g.allocator=ggml_gallocr_new(ggml_backend_metal_pipeline_shared_type(s.model->backend));require(g.allocator,VT_COHERE_MEMORY);
        size_t bytes=0;ggml_gallocr_reserve_n_size(g.allocator,g.graph,nullptr,nullptr,&bytes);
        size_t tensors=0;for(auto value=ggml_get_first_tensor(g.ctx);value;value=ggml_get_next_tensor(g.ctx,value))++tensors;
        s.model->admit(VT_COHERE_MEM_ARENA,s.model->buffer_request(bytes,tensors));
        require(ggml_gallocr_reserve(g.allocator,g.graph),VT_COHERE_MEMORY);
        require(ggml_gallocr_alloc_graph(g.allocator,g.graph),VT_COHERE_MEMORY);
        for(const auto &input:g.inputs)ggml_backend_tensor_set(input.first,input.second.data(),0,input.second.size());
        t.arena=ggml_gallocr_get_buffer_size(g.allocator,0);t.metadata=ggml_get_mem_size(g.ctx);
        arena_live+=t.arena;metadata_live+=t.metadata;stats.arena_peak_bytes=std::max(stats.arena_peak_bytes,arena_live);
        stats.metadata_peak_bytes=std::max(stats.metadata_peak_bytes,metadata_live+ticket_metadata_live);
    }
    void submit(std::unique_ptr<Ticket> t) {
        s.check();uint64_t start=clock_ns();
        s.model->admit(VT_COHERE_MEM_METADATA,256u*1024);
        s.model->admit(VT_COHERE_MEM_ARENA,s.model->buffer_request(4096u*24+sizeof(ggml_metal_pipeline_receipt),3));
        t->compute_event=std::make_unique<Event>(*s.model,VT_COHERE_EVENT_COMPUTE);
        t->gpu=ggml_backend_metal_pipeline_submit(gpu,t->graph->graph,t->output,t->kind,t->steps,t->position,t->sequence,
            [](void *p){auto &r=*static_cast<Run *>(p);if(!r.chain_start)r.chain_start=clock_ns();},this);
        require(t->gpu,VT_COHERE_COMPUTE);
        t->ticket_metadata=ggml_backend_metal_pipeline_ticket_metadata(t->gpu);ticket_metadata_live+=t->ticket_metadata;
        stats.metadata_peak_bytes=std::max(stats.metadata_peak_bytes,metadata_live+ticket_metadata_live);
        stats.host_submit_ns+=clock_ns()-start;++stats.submitted_tickets;stats.scheduled_steps+=t->steps;
        if(t->kind==2)++submitted_next;
        tickets.push_back(std::move(t));stats.highwater=std::max(stats.highwater,uint32_t(std::count_if(tickets.begin(),tickets.end(),[](const auto&p){return p->kind==2;})));
    }
    ggml_metal_pipeline_receipt collect(bool drain=false) {
        require(!tickets.empty(),VT_COHERE_STATE);auto &t=*tickets.front();uint64_t start=clock_ns();
        ggml_metal_pipeline_receipt r{};ggml_metal_pipeline_ticket_stats ts{};
        bool ok=ggml_backend_metal_pipeline_collect(t.gpu,&r,&ts);
        chain_end=clock_ns();
        uint64_t elapsed=clock_ns()-start;if(drain)stats.drain_ns+=elapsed;else stats.host_collect_ns+=elapsed;
        ++stats.completed_tickets;stats.failed_cb+=uint32_t(ts.failed);stats.missing_timestamps+=uint32_t(ts.missing);
        stats.cb_created+=ts.created;stats.cb_completed+=ts.completed;stats.dispatches_encoded+=ts.dispatches;
        stats.dispatches_executed+=r.enabled?ts.dispatches:0;stats.controller_dispatches+=ts.controllers;stats.barriers_encoded+=ts.barriers;
        stats.executed_steps+=r.executed;stats.committed_steps+=r.committed;
        for(uint32_t i=0;i<ts.created&&i<32;++i)if(ts.starts[i]&&ts.ends[i]>ts.starts[i])intervals.emplace_back(ts.starts[i],ts.ends[i]);
        const auto *raw=reinterpret_cast<const uint8_t *>(&r);for(size_t i=0;i<sizeof(r);++i){stats.receipt_hash^=raw[i];stats.receipt_hash*=1099511628211ull;}
        bool valid=ok&&r.sequence==t.sequence&&r.kind==t.kind&&r.steps==t.steps&&r.dispatches==ts.dispatches&&r.count<=8&&r.executed==(r.enabled?t.steps:0)&&r.committed<=r.executed;
        if(valid&&!r.error&&t.kind==0&&s.pipeline_validate_checkpoints) {
            s.encoder_checkpoints.clear();
            for(auto value:t.checkpoints) {
                s.model->admit(VT_COHERE_MEM_HOST,ggml_nbytes(value));std::vector<float> bytes(ggml_nelements(value));
                ggml_backend_tensor_get(value,bytes.data(),0,ggml_nbytes(value));s.encoder_checkpoints.push_back(std::move(bytes));
            }
        }
        if(valid&&!r.error&&!s.cancelled.load(std::memory_order_acquire))t.compute_event->finish();
        arena_live-=t.arena;metadata_live-=t.metadata;ticket_metadata_live-=t.ticket_metadata;tickets.pop_front();
        require(valid,VT_COHERE_COMPUTE);return r;
    }
    void finish_stats() {
        stats.skipped_steps=stats.scheduled_steps-stats.executed_steps;
        stats.terminal_chunk_extra=stats.executed_steps-stats.committed_steps;
        stats.chain_wall_ns=chain_start?chain_end-chain_start:0;
        std::sort(intervals.begin(),intervals.end());
        if(!intervals.empty()) {
            uint64_t first=intervals[0].first,start=first,end=intervals[0].second;
            for(size_t i=1;i<intervals.size();++i)if(intervals[i].first<=end)end=std::max(end,intervals[i].second);
                else {stats.cb_envelope_union_ns+=end-start;start=intervals[i].first;end=intervals[i].second;}
            stats.cb_envelope_union_ns+=end-start;stats.cb_envelope_span_ns=end-first;
        }
    }
};
std::unique_ptr<Ticket> encoder_ticket(Run &run,const float *mel,uint32_t frames,uint32_t valid) {
    auto t=std::make_unique<Ticket>();auto &s=run.s;const auto &c=s.model->c;t->graph=std::make_unique<Graph>(s,16384);auto &g=*t->graph;
    std::vector<Tensor> flags;uint64_t elements=0;
    auto checkpoint=[&](Tensor v){auto flag=finite_status(g,v);flags.push_back(flag);elements+=ggml_nelements(flag);g.expand(flag);if(s.pipeline_validate_checkpoints){ggml_set_output(v);t->checkpoints.push_back(v);}};
    auto x=g.input(GGML_TYPE_F32,{c.mel_bins,frames,1},mel,size_t(frames)*c.mel_bins*4,size_t(frames-valid)*c.mel_bins*4);
    x=g.subsample(x,valid);if(x->ne[1]!=s.frames)x=ggml_view_2d(g.ctx,x,x->ne[0],s.frames,x->nb[1],0);checkpoint(x);
    for(uint32_t i=0;i<c.encoder_layers;++i){x=g.encoder_layer(x,i);checkpoint(x);}
    auto normalized=g.norm(x,"model.encoder.out_norm",c.encoder_epsilon);
    auto projection=g.linear(normalized,"model.multi_modal_projector.linear");checkpoint(projection);
    for(uint32_t i=0;i<c.decoder_layers;++i) {
        const auto p="model.decoder.layers."+std::to_string(i)+".encoder_attn";
        auto k=g.head_norm(g.linear(projection,p+".k_proj"),p+".k_norm",c.decoder_heads,c.decoder_head_dim,c.decoder_epsilon);
        auto v=ggml_reshape_3d(g.ctx,g.linear(projection,p+".v_proj"),c.decoder_head_dim,c.decoder_heads,s.frames);
        g.expand(ggml_cpy(g.ctx,k,s.cache[i].cross_k));g.expand(ggml_cpy(g.ctx,v,s.cache[i].cross_v));
    }
    t->output=ggml_new_tensor_1d(g.ctx,GGML_TYPE_I32,elements);size_t offset=0;
    for(auto flag:flags){g.expand(ggml_cpy(g.ctx,flag,ggml_view_1d(g.ctx,t->output,ggml_nelements(flag),offset)));offset+=ggml_nbytes(flag);}
    run.prepare(*t);return t;
}
std::unique_ptr<Ticket> decoder_ticket(Run &run,const int32_t *prompt,uint32_t sequence,uint32_t position,uint32_t steps) {
    auto t=std::make_unique<Ticket>();t->sequence=sequence;t->position=position;t->steps=steps;t->kind=prompt?1:2;
    auto &s=run.s;t->graph=std::make_unique<Graph>(s,4096);auto &g=*t->graph;Tensor next=nullptr;std::vector<Tensor> decisions;
    for(uint32_t step=0;step<steps;++step) {
        Tensor id=prompt?g.input(GGML_TYPE_I32,{1},prompt+step,4):step==0?ggml_view_1d(g.ctx,run.control,1,6*sizeof(uint32_t)):next;
        auto x=ggml_get_rows(g.ctx,s.model->at("model.decoder.embed_tokens.weight"),id);
        for(uint32_t layer=0;layer<s.model->c.decoder_layers;++layer)x=g.decoder_layer(x,layer,position+step);
        x=g.norm(x,"model.decoder.norm",s.model->c.decoder_epsilon);
        auto logits=ggml_mul_mat(g.ctx,g.weight("model.decoder.embed_tokens.weight",true),x);require(ggml_prec_set_acc(logits,GGML_PREC_F32),VT_COHERE_UNSUPPORTED);
        auto decision=greedy_top2(g,logits);decisions.push_back(decision);g.expand(decision);next=ggml_view_1d(g.ctx,decision,1,0);
    }
    t->output=ggml_new_tensor_2d(g.ctx,GGML_TYPE_I32,4,steps);
    for(uint32_t step=0;step<steps;++step)g.expand(ggml_cpy(g.ctx,decisions[step],ggml_view_1d(g.ctx,t->output,4,size_t(step)*16)));
    run.prepare(*t);return t;
}
}
extern "C" int32_t vt_cohere_pipeline_run(vt_cohere_session *p,uint64_t generation,const float *mel,size_t count,uint32_t frames,uint32_t valid,
    const int32_t *prompt,uint32_t prompt_count,uint32_t eos,uint32_t limit,vt_cohere_pipeline_result *out,vt_cohere_pipeline_stats *stats) {
    try {
        cohere::require(p&&out&&stats&&out->struct_size==sizeof(*out)&&out->version==1&&stats->struct_size==sizeof(*stats)&&stats->version==1&&
            generation&&mel&&prompt&&prompt_count==6&&limit>0&&limit<=506&&eos<16384&&valid>0&&valid<=frames);
        auto &s=p->value;std::lock_guard<std::mutex>lock(s.model->mutex);
        cohere::require(s.experiment&&!s.ready&&!s.failed&&!s.position&&!s.greedy_active&&!s.greedy_terminal&&s.greedy_policy==VT_COHERE_GREEDY_N8&&
            s.encoder_execution==VT_COHERE_ENCODER_RESIDENT&&s.model->o.backend==VT_COHERE_METAL&&s.model->o.max_tokens==512&&
            cohere::nano_aux_profile(s.model->c)&&!s.model->cb_profile&&!s.encoder_layout&&!s.decoder_partition,VT_COHERE_STATE);
        cohere::require(ggml_backend_metal_pipeline_shared_type(s.model->backend)!=nullptr,VT_COHERE_UNSUPPORTED);
        cohere::require(count==size_t(frames)*s.model->c.mel_bins&&frames<=s.model->o.max_frames,VT_COHERE_LIMIT);
        for(uint32_t i=0;i<6;++i)cohere::require(prompt[i]>=0&&prompt[i]<16384);
        for(size_t i=0;i<size_t(valid)*s.model->c.mel_bins;++i)cohere::require(std::isfinite(mel[i]));
        s.check();vt_cohere_pipeline_result result{};result.struct_size=sizeof(result);result.version=1;result.generation=generation;
        try {
            s.frames=(valid+7)/8;cohere::allocate_cache(s);Run run(s,generation,eos,limit);
            uint64_t start=clock_ns();auto encoder=encoder_ticket(run,mel,frames,valid);auto prefill=decoder_ticket(run,prompt,1,0,6);
            std::deque<std::unique_ptr<Ticket>> initial;uint32_t position=6,sequence=2,remaining=limit-1;
            while(initial.size()<3&&remaining){uint32_t steps=std::min(remaining,8u);initial.push_back(decoder_ticket(run,nullptr,sequence++,position,steps));position+=steps;remaining-=steps;}
            run.stats.host_prepare_ns+=clock_ns()-start;
            run.submit(std::move(encoder));run.submit(std::move(prefill));while(!initial.empty()){run.submit(std::move(initial.front()));initial.pop_front();}
            uint32_t next_collected=0;bool terminal=false;
            while(!run.tickets.empty()) {
                s.check();auto kind=run.tickets.front()->kind;
                if(kind==2){
                    if(!terminal&&next_collected+2<(limit-1+7)/8){++run.stats.ahead2_eligible;if(run.submitted_next>=next_collected+3)++run.stats.ahead2_receipts;}
                    ++next_collected;
                }
                auto receipt=run.collect(terminal);cohere::require(!receipt.error,VT_COHERE_COMPUTE);
                if(receipt.count) {
                    cohere::require(!terminal&&result.count+receipt.count<=506,VT_COHERE_COMPUTE);
                    for(uint32_t i=0;i<receipt.count;++i){auto &d=result.decisions[result.count++];d.token=receipt.decisions[i][0];d.runner_up=receipt.decisions[i][1];std::memcpy(&d.margin,&receipt.decisions[i][2],4);}
                    result.position=receipt.position;result.generated=receipt.generated;result.stop=receipt.stop;terminal=receipt.stop!=0;
                }
                if(kind==2&&!terminal&&remaining) {
                    start=clock_ns();uint32_t steps=std::min(remaining,8u);auto next=decoder_ticket(run,nullptr,sequence++,position,steps);
                    position+=steps;remaining-=steps;run.stats.host_prepare_ns+=clock_ns()-start;run.submit(std::move(next));
                }
            }
            s.check();cohere::require(terminal&&result.count==result.generated&&result.position==result.generated+5,VT_COHERE_COMPUTE);
            run.finish_stats();s.position=result.position;s.greedy_generated=result.generated;s.greedy_pending=result.decisions[result.count-1].token;
            s.greedy_generation=generation;s.greedy_eos=eos;s.greedy_limit=limit;s.greedy_terminal=true;s.greedy_active=false;s.ready=true;
            *stats=run.stats;*out=result;
        }catch(...){s.failed=true;s.ready=false;throw;}
        return VT_COHERE_OK;
    }catch(const cohere::Failure&e){return e.code;}catch(const std::bad_alloc&){return VT_COHERE_MEMORY;}catch(...){return VT_COHERE_COMPUTE;}
}
#else
extern "C" int32_t vt_cohere_pipeline_run(vt_cohere_session *,uint64_t,const float *,size_t,uint32_t,uint32_t,const int32_t *,uint32_t,uint32_t,uint32_t,vt_cohere_pipeline_result *,vt_cohere_pipeline_stats *) {return VT_COHERE_UNSUPPORTED;}
#endif
