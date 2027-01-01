# Local ASR field notes: TinyASR, Parakeet, Whisper

What we found and fixed in the three other local speech engines in Voicetypr. Measurements are from an Apple M4 Pro unless stated, and they use public recordings. Cohere has [its own report](./cohere-transcribe-2-8bit-ane.md).

- [TinyASR](#tinyasr): 1.68× to 1.78× faster Bangla with the same word error rate
- [Parakeet](#parakeet-ultra-and-v3): a selective INT8 export, safer dictionary hints, fewer invented words
- [Whisper](#whisper): a context leak between dictations, and a beam search that was not running

## TinyASR

Small CPU models that cover 73 languages in 38 packs, used on desktop and mobile. PRs [#503](https://github.com/ideaplexa/voicetypr/pull/503), [#505](https://github.com/ideaplexa/voicetypr/pull/505) and [#508](https://github.com/ideaplexa/voicetypr/pull/508).

![TinyASR decode time, peak scratch memory and mobile library size, before and after](./assets/tinyasr-and-mobile-gains.png)

**Every clip was encoded twice.** At the end of the audio, the runtime asked an end-of-utterance head for a verdict. About 28 packs, including Bangla, have no such head. The code ran a second full encode and decode before noticing, which took 36% of Bangla runtime. It now checks first.

**Attention built matrices it did not need.** Three changes to the Zapformer encoder:

- Add relative positions straight into the scores, instead of building a full `pos_all` matrix. This removes 39.3 MiB of scratch on a 21 s clip.
- Store `proj` and `proj_t` as INT8, which saves 5.51 MiB of resident memory.
- Process queries in tiles of 128. Peak scratch on the Bangla pack fell from 45.0 to 32.0 MiB.

| 20 Bangla FLEURS clips, PR #505 | Before | After |
|---|---:|---:|
| Beam 2, total time | 3,907 ms (75× real time) | 2,322 ms (126×), **1.68× faster** |
| Beam 1, speed | 80× real time | 142× real time, **1.78× faster** |
| Word error rate, beam 2 | 15.10% | 15.10% |

**Beam search dropped legal moves.** A blank token cannot have duration 0, but that illegal pair still used up a beam slot and could push out a better word. The search now ranks only legal token and duration pairs, checked against exhaustive ranking on a small grid. It changed no transcript in our test clips, so this is a correctness fix, not a measured accuracy gain.

**Loading made about 1,187 small reads.** A `.tzf` pack now loads with one sequential read and no `unsafe` code: 134–275 ms before, about 70–78 ms after.

**Newer x86 chips used the slow path.** Chips with AVX-512 VNNI but no AVX-VNNI, such as Zen 4 and Ice Lake, now have a 256-bit `Avx512VnniVl` kernel. The release library contains no 512-bit `%zmm` instructions. **We have not run this kernel yet**, because none of our machines supports it. A bit-exact test covers it on machines that do, but CI does not run that test yet.

**Mobile libraries carried symbols and unoptimized code.** A release profile with link-time optimization and stripping fixed that:

| arm64 library | Before | After |
|---|---:|---:|
| iOS static archive (`.a`, simulator slice) | 24.5 MiB | 9.1 MiB |
| Android shared library (`.so`) | 5.2 MiB | 2.8 MiB |

These are the files as built. The Android build already stripped symbols when packaging, so the installed saving is smaller: 3.8 to 2.8 MiB. A static archive is also larger than what it adds to an app.

**For users:** offline dictation in many languages larger models skip, with less waiting and lower memory peaks.

**Get it:** the models are [TelegramMessenger/TinyASR](https://huggingface.co/TelegramMessenger/TinyASR). Our changes are in [`tools/voicetypr-tinyasr`](../../tools/voicetypr-tinyasr) and [`tools/voicetypr-mobile-ffi`](../../tools/voicetypr-mobile-ffi).

## Parakeet Ultra and V3

Core ML on macOS, ONNX on Windows CPUs. Runtime changes are in PR [#504](https://github.com/ideaplexa/voicetypr/pull/504).

**Full INT8 cost too much accuracy.** The widely used public INT8 export of V3 loses accuracy. Ours quantizes selected weight matrices and keeps sensitive parts, including convolutions, in FP32. There was no retraining.

| ONNX build | Raw WER | Processing speed | Download |
|---|---:|---:|---:|
| `istupakov` V3 INT8 (control) | 8.77% | about 11.8× real time | 670 MB |
| **Voicetypr V3, selective INT8** | **5.73%** | about 13.2× real time | 948 MB |
| **Voicetypr Ultra, selective INT8** | **5.24%** | about 13.2× real time | 948 MB |

100 FLEURS clips in English, German, Spanish and Polish, on a Ryzen 7 5825U with 8 threads. The two V3 rows show the effect of quantization alone. Ultra is also a newer checkpoint, so its full gap to the control is not all ours. The cost is a larger download.

**Dictionary hints could insert words nobody said.** With a large term pack, the built-in boost on macOS did exactly that.

- On macOS, V3 gets no acoustic hints. Ultra accepts up to 25 personal spellings.
- On Windows, both models use a prefix trie with at most two branches and an acoustic floor, so a hint needs support in the audio.
- Both are opt-in under Labs. Uncalibrated languages get no hints.

**Long recordings were cut mid-word.** Windows now looks for a quiet 100 ms between 25 and 30 seconds. macOS uploads use pause-aligned windows of up to 90 seconds.

**Noise could turn into words.** When audio would need a volume boost, a Silero speech check now runs first. If it finds no speech, we skip the extra retries that tend to invent text. We never lower the gain: an earlier version did, and review found it lost quiet speech.

On 50 synthetic noise clips, Ultra returned text on 0 and V3 on 6. Three speech samples at −48 dBFS still came through on both models. Skipping retries made no difference on this noise set, so V3's remaining 6 come from the first pass.

**Not measured yet:** Windows memory, speed and real-speech accuracy after PR #504.

**For users:** better accuracy on ordinary Windows CPUs with no GPU, and fewer invented words.

**Get it:** [Parakeet Ultra](https://huggingface.co/ideaplexa/parakeet-ultra-onnx-u8-voicetypr) (pinned at [`c4ceb4a2`](https://huggingface.co/ideaplexa/parakeet-ultra-onnx-u8-voicetypr/tree/c4ceb4a24d2658cf9f83b1582509dcebdc110495)) and [Parakeet V3](https://huggingface.co/ideaplexa/parakeet-tdt-0.6b-v3-onnx-u8-voicetypr) (pinned at [`59e1015a`](https://huggingface.co/ideaplexa/parakeet-tdt-0.6b-v3-onnx-u8-voicetypr/tree/59e1015a7a6154bbde56f6cc132423634b4911cb)), both CC-BY-4.0. Credit to NVIDIA for Parakeet TDT V3 and to Moondream / M87 Labs for Ultra.

## Whisper

GPU decoding through whisper.cpp: Metal on macOS, Vulkan on Windows. PRs [#506](https://github.com/ideaplexa/voicetypr/pull/506) and [#509](https://github.com/ideaplexa/voicetypr/pull/509).

![Error rate with and without the state leak, and with real beam search by language](./assets/whisper-state-leak-and-beam5.png)

**One dictation leaked into the next.** To save time, we had started reusing Whisper's decoder state between takes ([#495](https://github.com/ideaplexa/voicetypr/pull/495), published in v2.2.0-beta.12). With `no_context = false`, whisper.cpp also kept the last take's text and used it as context for the next one.

| 40 takes that switch language | Error rate | Takes lost |
|---|---:|---:|
| Fresh state every take | 3.4% | |
| Reused state, Mac settings | **22.3%** | 4 |
| Reused state, Windows sidecar settings | **40.2%** | 6 |
| Reused state, Mac settings, `no_context = true` | 3.4% | |

The fix is that one setting, on both platforms. It clears old text at the start of each call, keeps context within a long take, and keeps the speed gain from reuse. On Mac settings, output matched a fresh state on 74 of 75 clips, including all 40 above. The Windows figure used the sidecar's parameters on a Mac. We have not repeated it on the real Vulkan sidecar.

**"Beam 5" was one random decoder.** We asked for beam size 5 but set temperature to 0.2. Above zero, whisper.cpp switches from beam search to sampling, here with a single decoder. Starting at 0.0 restores beam search:

- Error fell from **7.02% to 6.48%** on 120 clips (95% CI of the change: −1.00 to −0.13 points).
- Five of eight languages improved, Korean the most (14.08% to 11.17%). German and Spanish did not change. Polish got worse, 5.36% to 5.75%.
- Decoding takes about 6–11% longer, and the self-attention cache grows from 10.5 to 73.4 MB on Turbo.

**Was anything else leaking?** Reused and fresh states still differed slightly at temperature 0. The cause was the random generator in `decoders[0].rng`, which carries over between takes. Matching only that generator gave identical tokens and log-probabilities on 10 of 10 clips, in both directions. No text, audio or cache content was carried over.

**Unsuitable GPUs now fail closed.** On Windows, the Vulkan sidecar rejects software adapters and runs a short timed encode before accepting a GPU. A refused GPU stays refused for the session instead of failing on every take. CPUs without the required instructions get a clear error instead of a crash. The probe timing still needs a check on real Windows hardware.

**For users:** one dictation no longer influences the next, which matters for privacy as well as accuracy, and most languages get slightly better text.

**Get it:** the fixes are in [`src-tauri/src/whisper`](../../src-tauri/src/whisper) and [`sidecar/whisper-vulkan`](../../sidecar/whisper-vulkan). The engine is [whisper.cpp](https://github.com/ggml-org/whisper.cpp).

[How AI agents were used](./README.md#how-ai-agents-were-used) · [All reports](./README.md)
