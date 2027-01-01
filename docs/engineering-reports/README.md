# Engineering reports: local speech recognition

How we made the on-device speech models in [Voicetypr](https://github.com/ideaplexa/voicetypr) smaller, faster and more correct. Each report covers what broke, how we proved it, the fix, and what we have not tested.

1. [Cohere Transcribe 2.0 (2B) in 8-bit on the Apple Neural Engine](./cohere-transcribe-2-8bit-ane.md)
2. [Field notes: TinyASR, Parakeet and Whisper](./local-asr-optimization-field-notes.md)

## Summary

| Model family | Runs on | Main result | Get it | PRs |
|---|---|---|---|---|
| **Cohere Transcribe 2.0 (2B)** | macOS, Neural Engine + CPU | 4.34 → 2.26 GB and 720 → 373 ms median, with the same 5.11% pooled WER as FP16 | [Core ML 8-bit](https://huggingface.co/ideaplexa/cohere-transcribe-2.0-coreml-voicetypr) | [#507](https://github.com/ideaplexa/voicetypr/pull/507), [#510](https://github.com/ideaplexa/voicetypr/pull/510) |
| **Parakeet Ultra and V3** | macOS Core ML, Windows CPU | 5.24% (Ultra) and 5.73% (V3) WER, against 8.77% for a public V3 INT8 export | [Ultra ONNX](https://huggingface.co/ideaplexa/parakeet-ultra-onnx-u8-voicetypr), [V3 ONNX](https://huggingface.co/ideaplexa/parakeet-tdt-0.6b-v3-onnx-u8-voicetypr) | [#504](https://github.com/ideaplexa/voicetypr/pull/504) |
| **TinyASR** | CPU, desktop and mobile | 1.68× to 1.78× faster Bangla, same WER; peak scratch 45 → 32 MiB | [Upstream models](https://huggingface.co/TelegramMessenger/TinyASR), [our runtime](../../tools/voicetypr-tinyasr) | [#503](https://github.com/ideaplexa/voicetypr/pull/503), [#505](https://github.com/ideaplexa/voicetypr/pull/505), [#508](https://github.com/ideaplexa/voicetypr/pull/508) |
| **Whisper** | Metal and Vulkan GPUs | Stopped text leaking between dictations (22.3% → 3.4% error when switching language, Mac settings); beam search restored (7.02% → 6.48%) | [whisper.cpp](https://github.com/ggml-org/whisper.cpp), [our integration](../../src-tauri/src/whisper) | [#506](https://github.com/ideaplexa/voicetypr/pull/506), [#509](https://github.com/ideaplexa/voicetypr/pull/509) |

The rows use different test sets and hardware, so do not compare error rates between them.

**Release status, 1 January 2027:** all eight PRs are merged to `main`. The newest published build, v2.2.0-beta.12, predates them. The two Parakeet ONNX exports shipped earlier, from v2.2.0-beta.7.

## Downloads and licences

Our exports are in one Hugging Face collection: **[Voicetypr Optimized ASR Models](https://huggingface.co/collections/ideaplexa/voicetypr-optimized-asr-models-6b36e867852378cf860418fd)**.

| Repository | Licence |
|---|---|
| [cohere-transcribe-2.0-coreml-voicetypr](https://huggingface.co/ideaplexa/cohere-transcribe-2.0-coreml-voicetypr) | Apache-2.0 |
| [parakeet-ultra-onnx-u8-voicetypr](https://huggingface.co/ideaplexa/parakeet-ultra-onnx-u8-voicetypr) | CC-BY-4.0 |
| [parakeet-tdt-0.6b-v3-onnx-u8-voicetypr](https://huggingface.co/ideaplexa/parakeet-tdt-0.6b-v3-onnx-u8-voicetypr) | CC-BY-4.0 |
| [lfm25-350m-r3-q8-gguf](https://huggingface.co/ideaplexa/lfm25-350m-r3-q8-gguf) (text cleanup, not speech) | LFM Open License v1.0, which limits commercial use |

Voicetypr's own code is [AGPL-3.0](../../LICENSE).

## How AI agents were used

AI coding agents built the model variants, ran the ablations, wrote patches and drafted these reports.

- **Different model families checked each other.** For the Whisper bugs, one OpenAI model and one Anthropic model audited the code separately. Both found the same two causes. One traced them through the whisper.cpp source, and the other reproduced them on hardware.
- **Reviews changed the outcome.** They caught a noise fix that lost quiet speech, and dictionary hints that inserted words. Both were corrected before merging.
- **How these reports were checked.** We recomputed the Cohere held-out error rates and latencies from the raw per-clip results. Other figures were traced to benchmark logs, build files, model cards or the linked PRs, and were not run again for the reports.

Agents can share blind spots, and most tests here ran on one Mac. If you get different numbers, please [open an issue](https://github.com/ideaplexa/voicetypr/issues).
