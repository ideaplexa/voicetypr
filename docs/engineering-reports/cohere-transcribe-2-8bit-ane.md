# Cohere Transcribe 2.0 (2B) in 8-bit on the Apple Neural Engine

We quantized the 2B Cohere Transcribe model to 8-bit Core ML for Mac dictation. Against the FP16 build on 120 held-out clips:

- **Size:** 2.26 GB, down 48% from 4.34 GB
- **Median latency:** 373 ms, down from 720 ms (1.9× faster)
- **Host memory (RSS):** 0.46 GB, down from 4.50 GB (9.8× lower)
- **Accuracy:** the same pooled error, 5.11% WER and 1.97% Japanese CER

![Size, latency, memory and word error rate for 2B FP16, 2B XFold 8-bit and Nano 8-bit](./assets/cohere-2b-xfold-pareto.png)

Two things stood in the way: a size limit that silently moves the encoder off the Neural Engine, and an overflow that blanks audio frames once it is on.

## What broke

### 1. Past 2 GiB, the encoder leaves the Neural Engine

Quantizing everything hurt accuracy, so we first kept sensitive layers in FP16. Some of those builds became roughly four to seven times slower to encode. Two builds that differ by one weight tensor show why:

| Build | Encoder weight file | Ops on Neural Engine | Ops on CPU | Mean encode |
|---|---:|---:|---:|---:|
| X6 | 2,144,511,616 B (2.8 MiB under 2 GiB) | 6,037 | 7 | 193 ms |
| X7 = X6 + one FP16 tensor | 2,149,415,168 B (1.8 MiB over 2 GiB) | 0 | 6,044 | 909 ms |

All 16 encoder builds we planned and timed agree: the 10 under 2 GiB ran on the Neural Engine, and the 6 over it ran entirely on CPU.

This is an empirical limit for this graph, on one M4 Pro with macOS 27.2.1. Core ML's compute plan reports the placement but not the reason, and we know of no documentation for the number.

![Encoder latency against weight file size, and latency by compute unit](./assets/ane-2gib-cliff-and-metal.png)

### 2. The Metal GPU was not a way out

| Build | CPU + Neural Engine | CPU + GPU | All units | Lowest cosine on GPU |
|---|---:|---:|---:|---:|
| FP16 | 1,527 ms | 1,414 ms | 1,142 ms | 0.925 |
| Mixed INT8/FP16, 2.79 GB (E) | 1,332 ms | 4,244 ms | 5,329 ms | 0.925 |
| Mixed INT8/FP16, 2.46 GB (XEarly) | 1,120 ms | 7,115 ms | 4,137 ms | 0.928 |

Mean encode + decode over 28 clips. These three encoders are over 2 GiB, so the first column ran them on CPU.

- **Slower in 8-bit.** The mixed builds took 3.2× to 6.4× as long with the GPU enabled.
- **Different output.** Encoder similarity to CPU FP16 fell below 0.93 in the worst clip, even for FP16 itself. The lowest-scoring clip was Spanish; the transcript that changed in every build was a long English one.
- **Heavy.** FP16 peaked at 18.6 GB RSS with CPU + GPU and 29.4 GB with all units.

FP16 did get somewhat faster on the GPU, but a CPU-only run was faster still (833 ms) and matched the reference exactly. The machine was shared and under load, so read these as large effects, not precise ratios.

### 3. Plain INT8 fits, but blanks frames

The fully INT8 encoder is 1.99 GB and runs on the Neural Engine in 186 ms. It also returned **216 all-zero frames** out of 6,119, and changed 4 of 28 transcripts.

Probes on a partly fixed build traced its remaining blanks to feed-forward (FFN) blocks. In the three layers involved, every frame whose down-projection input peaked at 4,096 or more became non-finite, and no frame below that did. The final normalization then turned those frames into zeros.

## The fix: XFold

Each FFN computes `down(SiLU(gate(x)) * up(x))`. The activation is only on the gate branch, so a constant can move across the product without changing the result:

```text
up'   = up / 16      (weights and bias)
down' = down * 16    (weights)
```

The value between them is 16× smaller, which keeps it clear of the overflow.

We applied this to all 96 FFNs by editing the quantization scales and biases. The INT8 codes are untouched, so the file is **the same size to the byte, with no added ops**. Blank frames went from **216 to 0**, and the encoder stayed on the Neural Engine at 180 ms.

The decoder runs better on CPU. It makes one small call per token, and averaged 203 ms per clip on CPU against 345 ms on the Neural Engine. The final split is **encoder on Neural Engine, decoder on CPU**.

## Held-out results

120 FLEURS test clips, 15 in each of 8 languages, with no overlap with the 28 clips used to choose the recipe. Apple M4 Pro, 48 GB, macOS 27.2.1, FluidAudio 0.18.8, known language, verbatim mode.

| Model (encoder / decoder) | Size | WER, 7 languages | Japanese CER | p50 / p95 | Host RSS |
|---|---:|---:|---:|---:|---:|
| 2B FP16 (CPU / CPU) | 4.34 GB | 5.11% | 1.97% | 719.5 / 861.8 ms | 4.50 GB |
| **2B XFold 8-bit (ANE / CPU)** | **2.26 GB** | **5.11%** | **1.97%** | **373.4 / 496.7 ms** | **0.46 GB** |
| 2B XFold 8-bit (ANE / ANE) | 2.26 GB | 5.11% | 1.97% | 499.2 / 738.2 ms | 0.23 GB |
| Nano 8-bit (ANE / ANE) | 0.51 GB | 6.44% | 2.76% | 212.5 / 344.5 ms | 0.29 GB |

| Language | 2B FP16 | 2B XFold 8-bit | Nano 8-bit |
|---|---:|---:|---:|
| English | 3.77% | 3.77% | 5.35% |
| Spanish | 1.67% | 1.67% | 2.51% |
| German | 1.93% | 1.93% | 2.21% |
| Polish | 3.07% | 3.07% | 5.75% |
| Arabic | 14.02% | 14.33% | 15.85% |
| Vietnamese | 4.33% | 4.09% | 6.01% |
| Korean | 8.74% | 8.74% | 9.22% |
| Japanese (CER) | 1.97% | 1.97% | 2.76% |

XFold beats Nano in all 8 languages, though German and Korean are one word apart. Nano is still faster and far smaller.

### Read these numbers with care

- **Equal error is not identical output.** 116 of 120 transcripts match FP16 token for token, and 118 match after normalization. Arabic is one word worse and Vietnamese one word better, which cancels out in the pooled score.
- **The encoder states do differ.** On the 28 tuning clips, XFold's lowest cosine against FP16 was 0.81, and one short Polish transcript changed. It failed our original 0.99 cosine gate. We chose it on held-out transcripts instead.
- **Scoring affects the absolute WER.** The published scorer splits Arabic words at diacritics. Keeping them whole gives 4.84% for both 2B builds and 6.18% for Nano, with the same ranking.
- **RSS is process memory only.** We did not measure memory the system holds for the Neural Engine outside the process.
- **One machine.** We have not measured 8 GB or 16 GB Macs, older macOS versions, or the other 6 supported languages.

## In Voicetypr

[PR #507](https://github.com/ideaplexa/voicetypr/pull/507) adds the model on macOS, and [PR #510](https://github.com/ideaplexa/voicetypr/pull/510) handles when to suggest it.

- **For users:** the full 2B model's accuracy, offline, with less waiting after you stop speaking and much less app memory than FP16.
- All 22 files are checked against pinned SHA-256 hashes before the model loads.
- It produces final text only. There is no live preview.
- Nano 8-bit stays the recommended download. Voicetypr picks the 2B model on its own only if it is already installed and the Mac has at least 16 GiB of memory. You can select it yourself on any supported Mac.
- The first load compiles the model for the Neural Engine and can take minutes. A warm load took 0.63 s.

## Get the model

**[ideaplexa/cohere-transcribe-2.0-coreml-voicetypr](https://huggingface.co/ideaplexa/cohere-transcribe-2.0-coreml-voicetypr)**, Apache-2.0. Voicetypr pins revision [`7e55105d`](https://huggingface.co/ideaplexa/cohere-transcribe-2.0-coreml-voicetypr/tree/7e55105d7e9c73699685a53df293f0227340a111). With FluidAudio 0.18.8 or later:

```swift
let models = try await CoherePipeline.loadModels(
    encoderDir: q8Dir, decoderDir: q8Dir, vocabDir: q8Dir,
    model: .transcribe2,
    decoderVariant: .v5Int8,                     // the default is the FP16 decoder
    encoderComputeUnits: .cpuAndNeuralEngine,
    decoderComputeUnits: .cpuOnly,
    wordTimestamps: false
)
```

**Credits.** Original model: [Cohere Labs, cohere-transcribe-2.0](https://huggingface.co/CohereLabs/cohere-transcribe-2.0) (Apache-2.0). Core ML conversion and runtime: [FluidInference, cohere-transcribe-2.0-coreml](https://huggingface.co/FluidInference/cohere-transcribe-2.0-coreml) (Apache-2.0) and [FluidAudio](https://github.com/FluidInference/FluidAudio). Our part is the quantization recipe and the measurements.

[How AI agents were used](./README.md#how-ai-agents-were-used) · [All reports](./README.md)
