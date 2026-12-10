"""Cloud accuracy reference: product mel -> NeMo encoder (PyTorch FP32) -> NeMo greedy TDT.

    python -I reference_run.py --nemo M.nemo --mel-bin parakeet-coreml-bench --manifest router.jsonl \
        --sim pgc4=parakeet_v3_encoder_pgc4.mlpackage --tmp PRIVATE_DIR | parakeet-coreml-bench score ...

Arms, all on the incumbent chunker's slices and the product frontend (GgmlPinned):
  fp32_ggml       every frame the product frontend marks valid (samples/160 + 1)
  fp32_nemo_len   the last frame dropped (NeMo's samples/160 valid frames)
  <v>_sim         fp32_ggml with every weight the package compressed (4/6-bit LUT or int8)
                  replaced by its decoded value, read from that package. Compressed constants that
                  are not module weights (int8 also quantizes the folded per-bucket positional
                  projections) are counted as not simulated and stay FP32.
Writes one JSON line per clip and arm to stdout ({clip, arm, text, tokens_sha256}) for the
score subcommand's stdin; texts never touch a file. The PCM handed to the mel binary lives in
--tmp only for the call. Aggregates go to stderr.
"""
import argparse
import hashlib
import json
import os
import subprocess
import sys

import numpy as np
import soundfile as sf
import torch

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import export_buckets as eb  # noqa: E402

SAMPLE_RATE = 16000
MAX_SAMPLES = 30 * SAMPLE_RATE
FALLBACK_SAMPLES = 15 * SAMPLE_RATE
HOP = SAMPLE_RATE // 10


def split(samples):
    """Port of src-tauri/src/parakeet/onnx/chunking.rs::split."""
    n = len(samples)
    if n == 0:
        return []
    if n <= MAX_SAMPLES:
        return [(0, n)]
    quiet = [bool(np.all(np.abs(samples[i:i + HOP]) < 0.003)) for i in range(0, n, HOP)]
    boundaries, quiet_start = [0], None
    for i, is_quiet in enumerate(quiet + [False]):
        if is_quiet and quiet_start is None:
            quiet_start = i
        if not is_quiet and quiet_start is not None:
            first, quiet_start = quiet_start, None
            if i - first >= 8:
                boundary = min((first + i) * HOP // 2, n)
                if boundary - boundaries[-1] >= 2 * SAMPLE_RATE and n - boundary >= 2 * SAMPLE_RATE:
                    boundaries.append(boundary)
    boundaries.append(n)
    chunks = []
    for a, b in zip(boundaries, boundaries[1:]):
        start = a
        while b - start > MAX_SAMPLES:
            chunks.append((start, start + FALLBACK_SAMPLES))
            start += FALLBACK_SAMPLES
        if start < b:
            chunks.append((start, b))
    return chunks


def compressed_encoder(model, package):
    import copy
    import coremltools as ct
    from coremltools.converters.mil.frontend.milproto.load import load as milload
    spec = ct.utils.load_spec(package)
    prog = milload(spec, specification_version=spec.specificationVersion,
                   file_weights_dir=os.path.join(package, 'Data/com.apple.CoreML/weights'))
    ops = [op for op in prog.functions['enc_4s'].operations
           if op.op_type in ('constexpr_lut_to_dense', 'constexpr_blockwise_shift_scale')]
    encoder = copy.deepcopy(model.encoder)
    params = dict(encoder.named_parameters())
    by_mil = {'encoder_' + name.replace('.', '_'): name for name in params}
    for op in ops:
        op.core = op.name.split('_to_fp16')[0]
    replaced, unnamed, skipped = 0, [], 0
    for op in ops:
        dense = np.asarray(op.materialized_val_inference(), dtype=np.float32)
        if op.core not in by_mil:
            if dense.shape == tuple(encoder.layers[0].conv.depthwise_conv.weight.shape):
                unnamed.append(dense)
            else:
                skipped += 1
            continue
        name = by_mil[op.core]
        assert tuple(dense.shape) == tuple(params[name].shape), name
        with torch.no_grad():
            params[name].copy_(torch.from_numpy(dense))
        replaced += 1
    # The renamed constants are the depthwise conv kernels with their BatchNorm folded in
    # by coremltools (W * gamma / sqrt(var + eps)). Match each to the folded kernel it decodes
    # closest to (one-to-one), then store it unfolded so the module's BatchNorm reapplies it.
    folded = {}
    for i, layer in enumerate(encoder.layers):
        bn = layer.conv.batch_norm
        scale = (bn.weight / torch.sqrt(bn.running_var + bn.eps)).detach().numpy()
        weight = layer.conv.depthwise_conv.weight.detach().numpy()
        folded[i] = (scale, weight * scale[:, None, None])
    taken = set()
    for dense in unnamed:
        errors = {i: float(np.mean((f - dense) ** 2)) for i, (_, f) in folded.items() if f.shape == dense.shape}
        best = sorted(errors, key=errors.get)
        assert best[0] not in taken and errors[best[0]] * 4 < errors[best[1]], 'AMBIGUOUS_CONSTANT'
        taken.add(best[0])
        scale = folded[best[0]][0]
        with torch.no_grad():
            encoder.layers[best[0]].conv.depthwise_conv.weight.copy_(torch.from_numpy(dense / scale[:, None, None]))
        replaced += 1
    assert len(taken) == len(unnamed) == len(encoder.layers), 'DEPTHWISE_MATCH'
    encoder.eval()
    return encoder, replaced, len(params), skipped


def mel(binary, window, fb, pcm, tmp):
    pcm_path, out_path = os.path.join(tmp, 'chunk.pcm.f32'), os.path.join(tmp, 'chunk.mel.f32')
    try:
        np.asarray(pcm, '<f4').tofile(pcm_path)
        frames = int(subprocess.run([binary, 'mel', window, fb, pcm_path, out_path], check=True,
                                    capture_output=True, text=True).stdout)
        data = np.fromfile(out_path, '<f4').reshape(frames, 128)
    finally:
        for p in (pcm_path, out_path):
            if os.path.exists(p):
                os.remove(p)
    return data


def encode(encoder, mel_fm):
    with torch.no_grad():
        x = torch.from_numpy(mel_fm.T.copy()).unsqueeze(0)
        out, length = encoder(audio_signal=x, length=torch.tensor([mel_fm.shape[0]]))
    return out[:, :, :int(length[0])], length


def decode(model, enc, length):
    with torch.no_grad():
        hyps = model.decoding.rnnt_decoder_predictions_tensor(encoder_output=enc, encoded_lengths=length)
    h = hyps[0] if not isinstance(hyps, tuple) else hyps[0][0]
    h = h[0] if isinstance(h, list) else h
    tokens = [int(t) for t in h.y_sequence]
    return tokens, model.tokenizer.ids_to_text(tokens) if tokens else ''


def tokens_digest(chunks):
    h = hashlib.sha256(b'tok-v1\0')
    h.update(len(chunks).to_bytes(8, 'little'))
    for tokens in chunks:
        h.update(len(tokens).to_bytes(8, 'little'))
        for t in tokens:
            h.update(int(t).to_bytes(4, 'little'))
    return h.hexdigest()


def main():
    p = argparse.ArgumentParser()
    p.add_argument('--nemo', required=True)
    p.add_argument('--mel-bin', required=True)
    p.add_argument('--manifest', required=True)
    p.add_argument('--sim', required=True, help='variant=package[,variant=package]; arm <variant>_sim')
    p.add_argument('--tmp', required=True)
    p.add_argument('--arms', default=None)
    a = p.parse_args()
    out = os.fdopen(os.dup(1), 'w')
    os.dup2(2, 1)
    sys.stdout = sys.stderr
    torch.set_grad_enabled(False)
    sims = dict(item.split('=', 1) for item in a.sim.split(','))
    arms = a.arms.split(',') if a.arms else ['fp32_ggml', 'fp32_nemo_len'] + [f'{v}_sim' for v in sims]
    model = eb.load_nemo(a.nemo)
    fz = model.preprocessor.featurizer
    window, fb = os.path.join(a.tmp, 'window.f32'), os.path.join(a.tmp, 'fb.f32')
    np.asarray(fz.window.numpy(), '<f4').tofile(window)
    np.asarray(fz.fb.numpy().reshape(128, -1), '<f4').tofile(fb)
    encoders = {'fp32_ggml': model.encoder, 'fp32_nemo_len': model.encoder}
    for variant, package in sims.items():
        if f'{variant}_sim' in arms:
            encoders[f'{variant}_sim'], replaced, total, skipped = compressed_encoder(model, package)
            print(json.dumps({'variant': variant, 'weights_replaced': replaced, 'encoder_parameters': total,
                              'compressed_constants_not_simulated': skipped}), file=sys.stderr)
    root = os.path.dirname(os.path.abspath(a.manifest))
    rows = [json.loads(line) for line in open(a.manifest)]
    chunks_total = 0
    for index, row in enumerate(rows):
        path = os.path.join(root, row['file'])
        raw = open(path, 'rb').read()
        if hashlib.sha256(raw).hexdigest() != row['wav_sha256']:
            sys.exit('WAV_SHA256')
        samples, sr = sf.read(path, dtype='float32')
        if sr != SAMPLE_RATE or samples.ndim != 1 or len(samples) != row['samples']:
            sys.exit('AUDIO')
        texts = {arm: [] for arm in arms}
        tokens = {arm: [] for arm in arms}
        for start, end in split(samples):
            chunks_total += 1
            features = mel(a.mel_bin, window, fb, samples[start:end], a.tmp)
            for arm in arms:
                f = features[:-1] if arm == 'fp32_nemo_len' else features
                enc, length = encode(encoders[arm], f)
                t, text = decode(model, enc, length)
                texts[arm].append(text)
                tokens[arm].append(t)
        for arm in arms:
            out.write(json.dumps({'clip': index, 'arm': arm, 'text': ' '.join(texts[arm]),
                                  'tokens_sha256': tokens_digest(tokens[arm])}) + '\n')
        out.flush()
        print(f'{index + 1}/{len(rows)}', file=sys.stderr)
    os.remove(window)
    os.remove(fb)
    print(json.dumps({'clips': len(rows), 'chunks': chunks_total}), file=sys.stderr)


if __name__ == '__main__':
    main()
