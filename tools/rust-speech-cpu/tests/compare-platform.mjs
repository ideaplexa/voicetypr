import fs from 'node:fs';
import {createHash} from 'node:crypto';

const fail=code=>{throw code;};
const hash=b=>createHash('sha256').update(b).digest('hex');
const floatBits=x=>{
  if(typeof x!=='number'||!Number.isFinite(x))fail(4);
  const b=Buffer.allocUnsafe(4);b.writeFloatLE(x);return b.readUInt32LE();
};
const stepEqual=(a,b)=>{
  if(!a||!b)return false;
  const integers=['frame','token','token_runner_up','duration','duration_runner_up','advanced_frames','forced_symbol_limit'];
  return integers.every(k=>Number.isSafeInteger(a[k])&&Number.isSafeInteger(b[k])&&a[k]===b[k])&&
    ['token_margin','duration_margin'].every(k=>floatBits(a[k])===floatBits(b[k]));
};
const read=p=>{
  const rows=fs.readFileSync(p,'utf8').trimEnd().split('\n').map(JSON.parse);
  if(rows.length!==100 || new Set(rows.map(r=>r.clip_id)).size!==100)fail(2);
  return new Map(rows.map(r=>[r.clip_id,r]));
};
function main(){
  if(process.argv.length!==6)fail(1);
  const [referenceF32,referenceQ8,actualF32,actualQ8]=process.argv.slice(2);
  const paths=[referenceF32,referenceQ8,actualF32,actualQ8];
  const sets=paths.map(read);const failures={identity:0,text:0,tokens:0,steps:0};
  let clips=0;
  for(const [index,precision] of [[0,'f32'],[1,'rowq8']]){
    for(const [id,ref] of sets[index]){
      const actual=sets[index+2].get(id);
      if(!actual){failures.identity++;continue;}
      const fields=['clip_id','language','samples','pcm_sha256','model_sha256','precision','frontend','semantics','math_policy'];
      if(!fields.every(k=>actual[k]===ref[k]) || actual.precision!==precision ||
         actual.frontend!=='ggml-pinned' || actual.math_policy!=='libm-0.2.16-soft-selected-v1' ||
         actual.threads!==1 || ref.threads!==1)failures.identity++;
      failures.text+=actual.text!==ref.text;
      failures.tokens+=JSON.stringify(actual.tokens)!==JSON.stringify(ref.tokens);
      if(!Array.isArray(actual.steps)||!Array.isArray(ref.steps))fail(4);
      failures.steps+=actual.steps.length!==ref.steps.length||!actual.steps.every((s,i)=>stepEqual(s,ref.steps[i]));
      clips++;
    }
  }
  const result={version:1,clips,passed:clips===200&&Object.values(failures).every(n=>n===0),failures,
    input_sha256:paths.map(p=>hash(fs.readFileSync(p)))};
  process.stdout.write(JSON.stringify(result)+'\n');
  if(!result.passed)process.exitCode=1;
}
try{main();}catch(e){process.stderr.write(`${typeof e==='number'?e:3}\n`);process.exitCode=1;}
