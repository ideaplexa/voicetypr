"""Export the Parakeet TDT 0.6B v3 encoder as static-shape Core ML buckets.

Clean-room export from NVIDIA's own .nemo with NeMo modules and coremltools:
    python export_buckets.py --nemo parakeet-tdt-0.6b-v3.nemo --out DIR [--check]

Contract of every bucket function `enc_<seconds>s`:
  inputs  mel            float16 [1, T, 128]  frame-major log-mel exactly as
                         rust-speech-cpu's frontend emits it, zero past L0
          stage_lengths  float16 [4]          [L0, L1, L2, L3]: valid frames
                         at the mel rate and after each stride-2 stage,
                         L(k+1) = ceil(Lk / 2)
  output  encoder        float16 [1, T3, 1024] frame-major; rows < L3 equal the
                         unpadded encoder, rows >= L3 are undefined
Padding is masked exactly as NeMo 3's MaskedConvSequential and conformer masks
do: every conv stage input is zeroed past its valid length, attention keys
past L3 get an additive -1e4 bias, and the conv module input is zeroed past L3
before its depthwise conv. Masks are built from float arithmetic
(clip(L - arange, 0, 1)) so the graph has no integer or boolean ops.

Writes multifunction packages `parakeet_v3_encoder_<variant>.mlpackage` (fp16,
pgc4 = 4-bit per_grouped_channel palettization, group 16) and manifest.json
with SHA-256 of every file. No audio or text is read or written.
"""
import argparse
import hashlib
import json
import math
import os
import shutil
import sys
import time

import numpy as np
import torch
import torch.nn.functional as F

NEMO_SHA256 = '3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d'
HF_COMMIT = '541d1f99c6b0c3cd0b11a95167540bb8edefd82b'
SAMPLE_RATE = 16000
HOP = 160
BUCKET_SECONDS = (4, 10, 15, 30)


def mel_frames(seconds):
    return seconds * SAMPLE_RATE // HOP + 1


def stage_lengths(frames):
    out = [frames]
    for _ in range(3):
        out.append(-(-out[-1] // 2))
    return out


def file_sha256(path):
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for block in iter(lambda: f.read(1 << 20), b''):
            h.update(block)
    return h.hexdigest()


def tree_manifest(root):
    files = {}
    for base, _, names in os.walk(root):
        for name in sorted(names):
            path = os.path.join(base, name)
            files[os.path.relpath(path, root)] = {'bytes': os.path.getsize(path), 'sha256': file_sha256(path)}
    return dict(sorted(files.items()))


def load_nemo(path):
    if file_sha256(path) != NEMO_SHA256:
        sys.exit('NEMO_SHA256')
    import nemo.collections.asr as nemo_asr
    model = nemo_asr.models.ASRModel.restore_from(path, map_location='cpu')
    model.eval()
    return model


def length_mask(length, size, dtype):
    return torch.clamp(length - torch.arange(size, dtype=dtype), 0.0, 1.0)


class StaticEncoder(torch.nn.Module):
    """NeMo ConformerEncoder forward for one static mel length T, masked by stage_lengths."""

    def __init__(self, encoder, frames):
        super().__init__()
        self.encoder = encoder
        self.frames = stage_lengths(frames)
        pre = encoder.pre_encode
        assert [type(m).__name__ for m in pre.conv] == ['Conv2d', 'ReLU', 'Conv2d', 'Conv2d', 'ReLU', 'Conv2d',
                                                       'Conv2d', 'ReLU']
        assert encoder.self_attention_model == 'rel_pos' and not encoder.att_context_size[0] >= 0
        encoder.pos_enc.extend_pe(self.frames[3], torch.device('cpu'), torch.float32)
        center = encoder.pos_enc.pe.size(1) // 2 + 1
        start, end = center - self.frames[3], center + self.frames[3] - 1
        self.register_buffer('pos_emb', encoder.pos_enc.pe[:, start:end].clone())
        self.xscale = encoder.pos_enc.xscale

    def forward(self, mel, lengths):
        dtype = mel.dtype
        conv = self.encoder.pre_encode.conv
        masks = [length_mask(lengths[k], self.frames[k], dtype).view(1, 1, -1, 1) for k in range(4)]
        x = mel.unsqueeze(1) * masks[0]
        x = torch.relu(conv[0](x)) * masks[1]
        x = torch.relu(conv[3](conv[2](x))) * masks[2]
        x = torch.relu(conv[6](conv[5](x))) * masks[3]
        t = self.frames[3]
        x = self.encoder.pre_encode.out(x.transpose(1, 2).reshape(1, t, 256 * 16))
        if self.xscale:
            x = x * self.xscale
        valid = length_mask(lengths[3], t, dtype)
        bias = ((valid - 1.0) * 10000.0).view(1, 1, 1, t)
        conv_mask = valid.view(1, 1, t)
        for layer in self.encoder.layers:
            x = self.layer(layer, x, bias, conv_mask)
        return x

    def layer(self, layer, x, bias, conv_mask):
        residual = x + layer.fc_factor * layer.feed_forward1(layer.norm_feed_forward1(x))
        residual = residual + self.attention(layer.self_attn, layer.norm_self_att(residual), bias)
        y = layer.norm_conv(residual).transpose(1, 2)
        cm = layer.conv
        y = F.glu(cm.pointwise_conv1(y), dim=1) * conv_mask
        y = cm.pointwise_conv2(cm.activation(cm.batch_norm(cm.depthwise_conv(y))))
        residual = residual + y.transpose(1, 2)
        residual = residual + layer.fc_factor * layer.feed_forward2(layer.norm_feed_forward2(residual))
        return layer.norm_out(residual)

    def attention(self, attn, x, bias):
        b, t = 1, self.frames[3]
        h, d = attn.h, attn.d_k
        q = attn.linear_q(x).view(b, t, h, d)
        k = attn.linear_k(x).view(b, t, h, d).transpose(1, 2)
        v = attn.linear_v(x).view(b, t, h, d).transpose(1, 2)
        p = attn.linear_pos(self.pos_emb).view(1, 2 * t - 1, h, d).transpose(1, 2)
        ac = torch.matmul((q + attn.pos_bias_u).transpose(1, 2), k.transpose(-2, -1))
        bd = torch.matmul((q + attn.pos_bias_v).transpose(1, 2), p.transpose(-2, -1))
        bd = F.pad(bd, (1, 0)).view(b, h, 2 * t, t)[:, :, 1:].reshape(b, h, t, 2 * t - 1)[:, :, :, :t]
        scores = (ac + bd) * (1.0 / math.sqrt(d)) + bias
        out = torch.matmul(torch.softmax(scores, dim=-1), v)
        return attn.linear_out(out.transpose(1, 2).reshape(b, t, h * d))


def nemo_encode(model, mel_fm, valid):
    """NeMo's own encoder on unpadded frame-major mel [T,128] -> [L3,1024]."""
    with torch.no_grad():
        x = torch.from_numpy(mel_fm[:valid].T.copy()).unsqueeze(0)
        out, length = model.encoder(audio_signal=x, length=torch.tensor([valid]))
    return out[0, :, :int(length[0])].T.numpy()


def static_encode(model, mel_fm, valid, seconds):
    frames = mel_frames(seconds)
    padded = np.zeros((frames, 128), np.float32)
    padded[:valid] = mel_fm[:valid]
    module = StaticEncoder(model.encoder, frames).eval()
    with torch.no_grad():
        out = module(torch.from_numpy(padded).unsqueeze(0), torch.tensor(stage_lengths(valid), dtype=torch.float32))
    return out[0, :stage_lengths(valid)[3]].numpy()


def cosine(a, b):
    a, b = a.astype(np.float64).ravel(), b.astype(np.float64).ravel()
    return float(a @ b / (np.linalg.norm(a) * np.linalg.norm(b)))


def convert(model, seconds, out_dir):
    import coremltools as ct
    frames = mel_frames(seconds)
    module = StaticEncoder(model.encoder, frames).eval()
    example = (torch.zeros(1, frames, 128), torch.tensor(stage_lengths(frames), dtype=torch.float32))
    with torch.no_grad():
        traced = torch.jit.trace(module, example)
    mlmodel = ct.convert(
        traced,
        inputs=[ct.TensorType('mel', shape=(1, frames, 128), dtype=np.float16),
                ct.TensorType('stage_lengths', shape=(4,), dtype=np.float16)],
        outputs=[ct.TensorType('encoder', dtype=np.float16)],
        convert_to='mlprogram',
        compute_precision=ct.precision.FLOAT16,
        compute_units=ct.ComputeUnit.CPU_AND_NE,
        minimum_deployment_target=ct.target.macOS15,
    )
    path = os.path.join(out_dir, f'enc_{seconds}s.mlpackage')
    mlmodel.save(path)
    return path


_LUT_CACHE = {}


def _memoized_kmeans():
    """Buckets share identical weights; k-means (random_state=0) runs once per tensor."""
    from coremltools.optimize.coreml import _quantization_passes as qp
    original = qp.palettize_weights.blockwise_compress
    if getattr(original, 'memoized', False):
        return

    def cached(original_data, mode, nbits, block_sizes, lut_function=None, cluster_dim=1, channel_axis=None,
               num_kmeans_workers=1):
        data = np.ascontiguousarray(original_data)
        key = (hashlib.sha256(data.tobytes()).hexdigest(), data.shape, str(data.dtype), mode, nbits,
               tuple(block_sizes), cluster_dim, channel_axis, lut_function is None)
        if key not in _LUT_CACHE:
            _LUT_CACHE[key] = original(original_data, mode, nbits, block_sizes, lut_function, cluster_dim,
                                       channel_axis=channel_axis, num_kmeans_workers=num_kmeans_workers)
        return _LUT_CACHE[key]

    cached.memoized = True
    qp.palettize_weights.blockwise_compress = staticmethod(cached)
    # coremltools forks its k-means pool after OpenMP is initialised, which hangs the
    # workers; a spawn-context pool avoids that.
    import multiprocessing
    qp.palettize_weights._compress_pool = multiprocessing.get_context('spawn').Pool(os.cpu_count())


def compress(path, out_path, variant):
    """pgc4 / pgc6: k-means palettization, per_grouped_channel, group 16; w8: int8 per-channel symmetric."""
    import coremltools as ct
    import coremltools.optimize.coreml as cto
    model = ct.models.MLModel(path, skip_model_load=True)
    if variant.startswith('pgc'):
        _memoized_kmeans()
        config = cto.OptimizationConfig(global_config=cto.OpPalettizerConfig(
            mode='kmeans', nbits=int(variant[3:]), granularity='per_grouped_channel', group_size=16,
            num_kmeans_workers=os.cpu_count()))
        cto.palettize_weights(model, config).save(out_path)
    elif variant == 'w8':
        config = cto.OptimizationConfig(global_config=cto.OpLinearQuantizerConfig(
            mode='linear_symmetric', dtype='int8', granularity='per_channel'))
        cto.linear_quantize_weights(model, config).save(out_path)
    else:
        raise ValueError(variant)


def multifunction(paths, out_path):
    import coremltools as ct
    desc = ct.utils.MultiFunctionDescriptor()
    for seconds, path in paths:
        desc.add_function(path, src_function_name='main', target_function_name=f'enc_{seconds}s')
    desc.default_function_name = f'enc_{paths[0][0]}s'
    ct.utils.save_multifunction(desc, out_path)


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--nemo', required=True)
    p.add_argument('--out', required=True)
    p.add_argument('--buckets', default=','.join(map(str, BUCKET_SECONDS)))
    p.add_argument('--check-mel', nargs='*', default=[],
                   help='frame-major f32 mel files (name.<valid>.f32) to check padded vs NeMo encoder')
    p.add_argument('--skip-export', action='store_true')
    p.add_argument('--variants', default='fp16,pgc4', help='fp16 plus any of pgc4, pgc6, w8')
    a = p.parse_args()
    buckets = [int(s) for s in a.buckets.split(',')]
    os.makedirs(a.out, exist_ok=True)
    torch.set_grad_enabled(False)
    model = load_nemo(a.nemo)
    report = {'nemo_sha256': NEMO_SHA256, 'hf_commit': HF_COMMIT, 'buckets': {}}
    for s in buckets:
        frames = mel_frames(s)
        report['buckets'][f'enc_{s}s'] = {'seconds': s, 'mel_frames': frames, 'encoder_frames': stage_lengths(frames)[3]}
    checks = []
    for path in a.check_mel:
        mel = np.fromfile(path, dtype='<f4').reshape(-1, 128)
        valid = mel.shape[0]
        seconds = next(s for s in buckets if mel_frames(s) >= valid)
        ref = nemo_encode(model, mel, valid)
        got = static_encode(model, mel, valid, seconds)
        checks.append({'bucket_s': seconds, 'valid_mel_frames': valid, 'encoder_frames': ref.shape[0],
                       'cosine': cosine(ref, got), 'max_abs': float(np.abs(ref - got).max())})
    report['padding_checks'] = checks
    if not a.skip_export:
        work = os.path.join(a.out, 'work')
        os.makedirs(work, exist_ok=True)
        variants = [v for v in a.variants.split(',') if v != 'fp16']
        paths = {v: [] for v in ['fp16'] + variants}
        for s in buckets:
            t = time.time()
            path = convert(model, s, work)
            paths['fp16'].append((s, path))
            timing = {'bucket_s': s, 'convert_s': round(time.time() - t, 1)}
            for variant in variants:
                t = time.time()
                out = os.path.join(work, f'enc_{s}s_{variant}.mlpackage')
                compress(path, out, variant)
                paths[variant].append((s, out))
                timing[f'{variant}_s'] = round(time.time() - t, 1)
            print(json.dumps(timing), file=sys.stderr)
        for variant, variant_paths in paths.items():
            if variant == 'fp16' and 'fp16' not in a.variants.split(','):
                continue
            out = os.path.join(a.out, f'parakeet_v3_encoder_{variant}.mlpackage')
            if os.path.exists(out):
                shutil.rmtree(out)
            multifunction(variant_paths, out)
            report[variant] = {'package': os.path.basename(out), 'files': tree_manifest(out)}
        shutil.rmtree(work)
    import coremltools
    report['toolchain'] = {'torch': torch.__version__, 'coremltools': coremltools.__version__,
                           'nemo': __import__('nemo').__version__, 'numpy': np.__version__}
    with open(os.path.join(a.out, 'manifest.json'), 'w') as f:
        json.dump(report, f, indent=2)
        f.write('\n')
    print(json.dumps(checks))


if __name__ == '__main__':
    main()
