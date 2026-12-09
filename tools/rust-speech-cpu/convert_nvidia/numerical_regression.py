#!/usr/bin/env python3
"""Original-weight Torch-functional cross-check, NOT the full NVIDIA NeMo oracle."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

import numpy as np
import torch
from torch.nn import functional as F


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--checkpoint", type=Path, required=True)
    parser.add_argument("--artifact", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--precision", choices=["f32", "rowq8"], default="f32")
    parser.add_argument("--rustc", default="rustc")
    parser.add_argument("--backend", choices=["scalar", "auto"], default="auto")
    args = parser.parse_args()
    digest = hashlib.sha256()
    with args.checkpoint.open("rb") as stream:
        for chunk in iter(lambda: stream.read(8 * 1024 * 1024), b""):
            digest.update(chunk)
    if digest.hexdigest() != "381d1cdc01457395bf9ca4f64a91bbe6d042b6fccd4d9aa88a52d15d63966d99":
        raise ValueError("checkpoint is not the pinned original")
    args.output.mkdir(exist_ok=False)
    root = args.output
    features = np.sin(np.arange(17 * 128, dtype=np.float32) * np.float32(0.037)).reshape(17, 128)
    features[-1] = 0
    features.astype("<f4").tofile(root / "features.bin")
    time = np.arange(20480, dtype=np.float64)
    pcm = (0.07 * np.sin(time * 0.031) + 0.02 * np.cos(time * 0.071)).astype("<f4")
    pcm.tofile(root / "pcm.bin")
    probe = root / "probe"
    subprocess.run([args.rustc, "--edition=2021", "-O", str(Path(__file__).with_name("regression.rs")), "-o", str(probe)], check=True)
    subprocess.run([str(probe.resolve()), str(args.artifact.resolve()), str(root.resolve()), args.precision, args.backend], check=True)
    torch.set_num_threads(1)
    torch.backends.mkldnn.enabled = False
    state = torch.load(args.checkpoint, weights_only=True, map_location="cpu", mmap=True)
    results = {}
    disagreements = []

    def compare(name, expected):
        actual = torch.from_numpy(np.fromfile(root / f"rust-{name}.bin", dtype="<f4")).reshape(expected.shape)
        delta = expected - actual
        results[name] = {
            "max_abs": delta.abs().max().item(),
            "relative_l2": (torch.linalg.vector_norm(delta) / torch.linalg.vector_norm(expected)).item(),
        }
        if not torch.isfinite(actual).all():
            raise ValueError("nonfinite numerical output")
        if args.precision == "f32" and not torch.allclose(expected, actual, atol=0.0003, rtol=0.0003):
            raise ValueError("F32 intermediate tolerance exceeded")
        if name.startswith("joint-"):
            for part, start, end in [("token", 0, 8193), ("duration", 8193, 8198)]:
                a = actual.flatten()[start:end]
                e = expected.flatten()[start:end]
                if a.argmax() != e.argmax():
                    disagreements.append({"step": name, "part": part, "expected": e.argmax().item(),
                        "actual": a.argmax().item(), "expected_margin": (e.topk(2).values[0] - e.topk(2).values[1]).item(),
                        "actual_margin": (a.topk(2).values[0] - a.topk(2).values[1]).item()})

    def linear(x, name, bias=False):
        return F.linear(x, state[name + ".weight"], state[name + ".bias"] if bias else None)

    def norm(x, name):
        return F.layer_norm(x, [1024], state[name + ".weight"], state[name + ".bias"], 1e-5)

    def feed_forward(x, name):
        return linear(F.silu(linear(x, name + ".linear1")), name + ".linear2")

    with torch.inference_mode():
        signal = torch.from_numpy(pcm).unsqueeze(0)
        signal = torch.cat((signal[:, :1], signal[:, 1:] - 0.97 * signal[:, :-1]), dim=1)
        spectrum = torch.stft(signal, n_fft=512, hop_length=160, win_length=400,
            window=state["preprocessor.featurizer.window"], center=True, pad_mode="reflect", return_complex=True)
        power = spectrum.real.square() + spectrum.imag.square()
        mel = torch.log(state["preprocessor.featurizer.fb"] @ power + 2**-24)
        centered = mel - mel.mean(dim=2, keepdim=True)
        mel = centered / ((centered.square().sum(dim=2, keepdim=True) / (mel.shape[2] - 1)).sqrt() + 1e-5)
        compare("mel", mel.transpose(1, 2))
        x = torch.from_numpy(features).reshape(1, 1, 17, 128)
        for index in [0, 2, 3, 5, 6]:
            name = f"encoder.pre_encode.conv.{index}"
            x = F.conv2d(x, state[name + ".weight"], state[name + ".bias"],
                stride=2 if index in [0, 2, 5] else 1,
                padding=1 if index in [0, 2, 5] else 0,
                groups=256 if index in [2, 5] else 1)
            if index not in [2, 5]:
                x = F.relu(x)
        x = linear(x.transpose(1, 2).reshape(1, 3, 4096), "encoder.pre_encode.out", True)
        compare("subsample", x)
        positions = torch.arange(2, -3, -1, dtype=torch.float32).unsqueeze(1)
        frequencies = torch.exp(torch.arange(0, 1024, 2, dtype=torch.float32) * -(np.log(10000.0) / 1024))
        pe = torch.zeros(1, 5, 1024)
        pe[:, :, 0::2] = torch.sin(positions * frequencies)
        pe[:, :, 1::2] = torch.cos(positions * frequencies)
        compare("positions", pe)
        mask = torch.tensor([False, False, True])
        attention_mask = mask[:, None] | mask[None, :]
        for layer in range(24):
            prefix = f"encoder.layers.{layer}"
            x = x + 0.5 * feed_forward(norm(x, prefix + ".norm_feed_forward1"), prefix + ".feed_forward1")
            normalized = norm(x, prefix + ".norm_self_att")
            name = prefix + ".self_attn"
            q, k, v = [linear(normalized, name + ".linear_" + suffix).reshape(1, 3, 8, 128).transpose(1, 2) for suffix in ["q", "k", "v"]]
            p = linear(pe, name + ".linear_pos").reshape(1, 5, 8, 128).transpose(1, 2)
            ac = (q + state[name + ".pos_bias_u"][None, :, None, :]) @ k.transpose(-2, -1)
            bd = (q + state[name + ".pos_bias_v"][None, :, None, :]) @ p.transpose(-2, -1)
            bd = F.pad(bd, (1, 0)).reshape(1, 8, -1, 3)[:, :, 1:].reshape(1, 8, 3, 5)[:, :, :, :3]
            scores = (ac + bd) / (128**0.5)
            attention = F.softmax(scores.masked_fill(attention_mask, -10000.0), dim=-1).masked_fill(attention_mask, 0.0)
            y = (attention @ v).transpose(1, 2).reshape(1, 3, 1024)
            x = x + linear(y, name + ".linear_out")
            y = norm(x, prefix + ".norm_conv").transpose(1, 2)
            y = F.conv1d(y, state[prefix + ".conv.pointwise_conv1.weight"])
            y = F.glu(y, dim=1).masked_fill(mask, 0.0)
            y = F.conv1d(y, state[prefix + ".conv.depthwise_conv.weight"], padding=4, groups=1024)
            bn = prefix + ".conv.batch_norm"
            y = F.batch_norm(y, state[bn + ".running_mean"], state[bn + ".running_var"], state[bn + ".weight"], state[bn + ".bias"], False, 0.1, 1e-5)
            y = F.conv1d(F.silu(y), state[prefix + ".conv.pointwise_conv2.weight"]).transpose(1, 2)
            x = x + y
            x = x + 0.5 * feed_forward(norm(x, prefix + ".norm_feed_forward2"), prefix + ".feed_forward2")
            x = norm(x, prefix + ".norm_out")
            compare(f"layer-{layer}", x)
        lstm = torch.nn.LSTM(640, 640, 2, batch_first=True)
        lstm.load_state_dict({key.split("lstm.")[1]: value for key, value in state.items() if "decoder.prediction.dec_rnn.lstm." in key})
        hidden = (torch.zeros(2, 1, 640), torch.zeros(2, 1, 640))
        for index, token in enumerate([8192, 7, 8111, 0]):
            prediction, hidden = lstm(state["decoder.prediction.embed.weight"][token].reshape(1, 1, 640), hidden)
            compare(f"predict-{index}", prediction)
            for layer in range(2):
                compare(f"hidden-{index}-{layer}", hidden[0][layer])
                compare(f"cell-{index}-{layer}", hidden[1][layer])
            logits = linear(F.relu(linear(x[:, :1, :], "joint.enc", True) + linear(prediction, "joint.pred", True)), "joint.joint_net.2", True)
            compare(f"joint-{index}", logits)
    report = {"precision": args.precision, "backend": args.backend, "comparisons": results, "disagreements": disagreements,
        "not_a_speech_accuracy_measurement": True, "not_the_full_nemo_oracle": True}
    (root / "functional-results.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({"comparisons": len(results), "max_abs": max(v["max_abs"] for v in results.values()),
        "max_relative_l2": max(v["relative_l2"] for v in results.values()), "joint_winner_disagreements": len(disagreements),
        "not_speech_accuracy": True, "not_full_nemo_oracle": True}))


if __name__ == "__main__":
    main()
