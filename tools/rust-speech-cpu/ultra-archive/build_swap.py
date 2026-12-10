"""Parakeet Ultra weights in NVIDIA's own V3 .nemo archive, nothing else changed.

Every archive member except model_weights.ckpt is copied byte for byte (same names, order,
modes, times), so tools that pin V3's model_config.yaml / tokenizer hashes accept it and only
the archive hash differs. The checkpoint keeps V3's keys, order and dtypes; 723 ASR tensors
come from moondream/parakeet-ultra (mapping identical to VOIC-40's export_ultra.py), the
frontend (preprocessor.*) stays V3's, Ultra's 6 vad_head tensors are not used.
usage: python -I build_swap.py
"""
import hashlib, io, json, pathlib, tarfile, torch
from safetensors.torch import load_file
root = pathlib.Path('/home/user/.capy/work/ultra-nemo')
V3 = root/'src/parakeet-tdt-0.6b-v3.nemo'; ST = root/'src/model.safetensors'
OUT = root/'out/parakeet-ultra-in-v3-archive.nemo'
RULES = [('conv.batch_norm.','conv.norm.'),('self_attn.pos_bias_u','self_attn.bias_u'),('self_attn.pos_bias_v','self_attn.bias_v'),('self_attn.linear_q.','self_attn.q_proj.'),('self_attn.linear_k.','self_attn.k_proj.'),('self_attn.linear_v.','self_attn.v_proj.'),('self_attn.linear_out.','self_attn.o_proj.'),('self_attn.linear_pos.','self_attn.relative_k_proj.'),('decoder.prediction.embed.','decoder.embedding.'),('decoder.prediction.dec_rnn.lstm.','decoder.lstm.'),('joint.pred.','decoder.decoder_projector.'),('joint.enc.','encoder_projector.'),('joint.joint_net.2.','joint.head.')]
def ultra_name(key):
    name = key.replace('encoder.pre_encode.out.','encoder.subsampling.linear.').replace('encoder.pre_encode.conv.','encoder.subsampling.layers.')
    for a, b in RULES: name = name.replace(a, b)
    return name
def sha_bytes(b): return hashlib.sha256(b).hexdigest()
def sha_file(p):
    h = hashlib.sha256()
    with open(p, 'rb') as f:
        for c in iter(lambda: f.read(1 << 22), b''): h.update(c)
    return h.hexdigest()
assert sha_file(V3) == '3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d'
assert sha_file(ST) == 'c9608f36d0ab956c14bfcc525479b0746b3b42a56f6949ec85c14eb7466717dc'
assert not OUT.exists(); OUT.parent.mkdir(exist_ok=True)
ultra = load_file(str(ST), device='cpu')
src = tarfile.open(V3, 'r:'); members = src.getmembers()
ck_member = next(m for m in members if m.name.endswith('model_weights.ckpt'))
state = torch.load(src.extractfile(ck_member), map_location='cpu', weights_only=True)
mapping = {}
for key, value in state.items():
    if key.startswith('preprocessor.'): continue
    name = ultra_name(key)
    assert name in ultra and ultra[name].shape == value.shape, key
    state[key] = ultra[name].to(value.dtype).contiguous(); mapping[key] = name
unused = sorted(set(ultra) - set(mapping.values()))
assert len(unused) == 6 and all(n.startswith('vad_head.') for n in unused), unused
prior = json.loads(pathlib.Path('/home/user/.capy/work/voic40/ultra-mapping.json').read_text())
assert prior['mapped'] == mapping and sorted(prior['retained_v3_frontend']) == sorted(k for k in state if k.startswith('preprocessor.'))
buf = io.BytesIO(); torch.save(state, buf); ckpt = buf.getvalue(); del buf
copied = {}
with tarfile.open(OUT, 'w', format=src.format) as dst:
    for m in members:
        if m is ck_member:
            n = tarfile.TarInfo(m.name); n.mode, n.mtime, n.uid, n.gid, n.uname, n.gname = m.mode, m.mtime, m.uid, m.gid, m.uname, m.gname
            n.size = len(ckpt); dst.addfile(n, io.BytesIO(ckpt))
        elif m.isfile():
            data = src.extractfile(m).read(); copied[m.name] = sha_bytes(data); dst.addfile(m, io.BytesIO(data))
        else:
            dst.addfile(m)
back = tarfile.open(OUT, 'r:')
for m in back.getmembers():
    if m.name in copied: assert sha_bytes(back.extractfile(m).read()) == copied[m.name], m.name
reloaded = torch.load(back.extractfile(next(m for m in back.getmembers() if m.name.endswith('model_weights.ckpt'))), map_location='cpu', weights_only=True)
assert list(reloaded) == list(state)
assert all(torch.equal(reloaded[k], ultra[n].to(reloaded[k].dtype)) for k, n in mapping.items())
manifest = {'output': OUT.name, 'bytes': OUT.stat().st_size, 'sha256': sha_file(OUT),
  'model_weights_ckpt_sha256': sha_bytes(ckpt), 'model_weights_ckpt_bytes': len(ckpt),
  'unchanged_members_sha256': copied,
  'inputs': {'v3_nemo': {'repo': 'nvidia/parakeet-tdt-0.6b-v3', 'revision': '541d1f99c6b0c3cd0b11a95167540bb8edefd82b', 'bytes': V3.stat().st_size, 'sha256': '3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d'},
             'ultra_safetensors': {'repo': 'moondream/parakeet-ultra', 'revision': '73175eb7aeb0d82f1e2a6b53b3aabc10a90bcd0b', 'bytes': ST.stat().st_size, 'sha256': 'c9608f36d0ab956c14bfcc525479b0746b3b42a56f6949ec85c14eb7466717dc'}},
  'mapped_tensors': len(mapping), 'retained_v3_frontend': sorted(k for k in state if k.startswith('preprocessor.')), 'unused_vad_head': unused,
  'checks': ['inputs hash-verified', 'mapping identical to VOIC-40 ultra-mapping.json', 'non-weight members byte-identical to V3', 'checkpoint key order equals V3', 'every mapped tensor bit-identical to Ultra after reload'],
  'torch': torch.__version__, 'script_sha256': sha_file(__file__)}
(root/'out/manifest.json').write_text(json.dumps(manifest, indent=1) + '\n')
print(json.dumps({k: manifest[k] for k in ('output', 'bytes', 'sha256', 'mapped_tensors')}))
