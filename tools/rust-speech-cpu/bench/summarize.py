import json,sys,collections
def summarize(path):
 records=[json.loads(l) for l in open(path) if l.startswith('{')];assert len(records) in [3,100]
 totals=collections.Counter();details=collections.Counter();counts=collections.Counter()
 for r in records:
  for stage in ['frontend','encoder','decoder']:
   assert sum(v[2] for k,v in r.items() if k==stage or k.startswith(stage+'/'))==r[stage][1]
  for k,(n,inc,exc) in r.items():
   if k=='frontend' or k.startswith('frontend/'):group='frontend'
   elif k=='decoder' or k.startswith('decoder/'):group='decoder'
   elif k.endswith('quantize_rows'):group='quantize'
   elif k.endswith('host_input_copy') or k.endswith('host_output_join'):group='host_copies'
   elif '/attention_core' in k:group='attention_core'
   elif '/pre_out' in k or '/pw1' in k or '/pw2' in k:group='pointwise_f64'
   elif k=='encoder/subsample' or k.startswith('encoder/subsample/'):group='subsampling'
   elif '/ffn' in k:group='ffn'
   elif '/attn_projection' in k:group='attention_projection'
   elif '/layer_norm' in k:group='layer_norm'
   else:group='everything_else'
   totals[group]+=exc
   if k.endswith('dispatch_wait'):details[k]+=inc;counts[k]+=n
  totals['total_stage_wall']+=sum(r[s][1] for s in ['frontend','encoder','decoder'])
 expected=sum(v for k,v in totals.items() if k!='total_stage_wall');assert expected==totals['total_stage_wall']
 return {'clips':len(records),'mean_ms':{k:v/len(records)/1e6 for k,v in totals.items()},'dispatch_inclusive_mean_ms':{k:v/len(records)/1e6 for k,v in details.items()},'dispatch_calls_per_clip':{k:v/len(records) for k,v in counts.items()}}
print(json.dumps({p:summarize(p) for p in sys.argv[1:]},indent=2))
