#!/usr/bin/env python3
"""Pinned maker oracle. Writes private binary fixtures, never transcripts/audio to logs."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--nemo-checkout", type=Path, required=True)
    parser.add_argument("--original-nemo", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--pcm-f32le", type=Path)
    parser.add_argument("--source", choices=["parakeet-v3", "parakeet-ultra"], default="parakeet-v3")
    args = parser.parse_args()
    spec = importlib.util.spec_from_file_location("converter", Path(__file__).parents[1] / "convert_nvidia.py")
    converter = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(converter)
    revision = subprocess.check_output(["git", "-C", str(args.nemo_checkout), "rev-parse", "HEAD"], text=True).strip()
    dirty = subprocess.check_output(["git", "-C", str(args.nemo_checkout), "status", "--porcelain", "--untracked-files=no"], text=True)
    if revision != converter.NEMO_REVISION or dirty:
        raise ValueError("oracle requires clean pinned NeMo v2.4.0 source")
    pins = converter.SOURCES[args.source]
    if args.original_nemo.stat().st_size != pins["bytes"] or converter.digest_file(args.original_nemo) != pins["sha256"]:
        raise ValueError("oracle requires a pinned original archive")
    converter.disk_guard(args.output.parent, 3 * pins["bytes"])
    sys.path.insert(0, str(args.nemo_checkout.resolve()))
    import numpy as np
    import torch
    import nemo
    from nemo.collections.asr.models import EncDecRNNTBPEModel
    from nemo.collections.asr.parts.submodules.transducer_decoding.tdt_label_looping import GreedyBatchedTDTLabelLoopingComputer
    import inspect

    if not Path(inspect.getfile(EncDecRNNTBPEModel)).resolve().is_relative_to(args.nemo_checkout.resolve()):
        raise ValueError("oracle imported a different NeMo installation")
    torch.set_num_threads(1)
    torch.set_num_interop_threads(1)
    torch.use_deterministic_algorithms(True)
    torch.backends.mkldnn.enabled = False
    args.output.mkdir(exist_ok=False)
    entries = {}
    joint_outputs = []

    def save(name, value):
        value = value.detach().cpu().contiguous()
        data = value.numpy().astype("<f4" if value.is_floating_point() else "<i8", copy=False).tobytes()
        (args.output / (name + ".bin")).write_bytes(data)
        entries[name] = {"shape": list(value.shape), "dtype": str(value.dtype), "sha256": hashlib.sha256(data).hexdigest()}

    model = EncDecRNNTBPEModel.restore_from(str(args.original_nemo), map_location=torch.device("cpu"))
    model = model.cpu().float().eval()
    if model.cfg.nemo_version != "2.3.0rc5":
        raise ValueError("unexpected saved training release")
    if args.pcm_f32le:
        pcm = np.fromfile(args.pcm_f32le, dtype="<f4")
    else:
        t = np.arange(20480, dtype=np.float64)
        pcm = (0.07 * np.sin(t * 0.031) + 0.02 * np.cos(t * 0.071)).astype("<f4")
    if pcm.ndim != 1 or len(pcm) < 320 or len(pcm) > 16000 * 30 or not np.isfinite(pcm).all():
        raise ValueError("invalid bounded PCM fixture")
    samples = torch.from_numpy(pcm).unsqueeze(0)
    lengths = torch.tensor([len(pcm)], dtype=torch.int64)
    hooks = []
    hooks.append(model.joint.joint_net.register_forward_hook(lambda _module, _inputs, output: joint_outputs.append(output.detach().clone())))
    hooks.append(model.encoder.pre_encode.register_forward_hook(lambda _module, _inputs, output: save("subsample", output[0])))
    for index, layer in enumerate(model.encoder.layers):
        hooks.append(layer.register_forward_hook(lambda _module, _inputs, output, index=index: save(f"layer-{index}", output)))
    with torch.inference_mode():
        save("pcm", samples)
        mel, mel_lengths = model.preprocessor(input_signal=samples, length=lengths)
        save("mel", mel)
        save("mel-lengths", mel_lengths)
        encoded, encoded_lengths = model.encoder(audio_signal=mel, length=mel_lengths)
        save("encoded", encoded)
        save("encoded-lengths", encoded_lengths)
        state = model.decoder.initialize_state(encoded.transpose(1, 2))
        for index, token in enumerate([8192, 7, 8111, 0]):
            prediction, state = model.decoder.predict(torch.tensor([[token]]), state, add_sos=False, batch_size=1)
            save(f"predict-{index}", prediction)
            for layer in range(2):
                save(f"hidden-{index}-{layer}", state[0][layer])
                save(f"cell-{index}-{layer}", state[1][layer])
            logits = model.joint.joint(encoded[:, :, :1].transpose(1, 2), prediction)
            save(f"joint-normalized-{index}", logits)
            save(f"joint-{index}", joint_outputs.pop())
        computer = GreedyBatchedTDTLabelLoopingComputer(
            decoder=model.decoder, joint=model.joint, blank_index=8192,
            durations=[0, 1, 2, 3, 4], max_symbols_per_step=10,
            preserve_alignments=True, preserve_frame_confidence=False,
            include_duration=True, allow_cuda_graphs=False,
        )
        hypotheses, alignments, state = computer.torch_impl(encoder_output=encoded.transpose(1, 2), encoder_output_length=encoded_lengths)
        for name in ["transcript", "timestamps", "token_durations", "current_lengths"]:
            value = getattr(hypotheses, name, None)
            if value is not None:
                save("greedy-" + name, value)
        for index, logits in enumerate(joint_outputs):
            save(f"greedy-logits-{index}", logits)
    for hook in hooks:
        hook.remove()
    manifest = {
        "oracle": "original NVIDIA NeMo v2.4.0, CPU F32 eval, dither disabled by eval",
        "nemo_revision": revision, "nemo_version": nemo.__version__,
        "source": args.source, "source_sha256": pins["sha256"], "torch": torch.__version__, "numpy": np.__version__,
        "synthetic_numerical_fixture_not_speech_accuracy": args.pcm_f32le is None,
        "entries": entries,
    }
    (args.output / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(json.dumps({"fixture_tensors": len(entries), "oracle_revision": revision}))


if __name__ == "__main__":
    main()
