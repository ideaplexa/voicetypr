# Own Parakeet V3 pilot

The hidden Windows x64 beta pilot is off by default. It requires OS-enabled
AVX2 and FMA. It does not add a selectable model or change the normal V3
download. Only V3 is eligible. A stable build ignores the flag. Keep the
ordinary V3 download installed so existing model selection and ORT fallback
remain available.

## Stage verified packages in a test profile

With Voicetypr stopped, use the test profile's `models/parakeet-onnx`
directory. Stage the folders below as sibling temporary directories, verify
the exact sizes and SHA-256 values before writing the marker, and rename each
completed folder into place. A marker is a plain ASCII string with no newline.
Do not replace an installed ORT folder or copy any model into the installer.

| Folder | File | Bytes | SHA-256 |
| --- | --- | ---: | --- |
| `parakeet-v3-own` | `parakeet-v3-w7-mse.bin` | 683503278 | `b40944502cb3c16589681aa0743f73cce8195da042cf60de7c560aaf9fcf4148` |
| `parakeet-v3-ort-local` | `encoder-model.int8.onnx` | 894357607 | `0874bc2b15de1b2211c73778b3529d53cf7ee9d2fbde7679951857a64eae59c8` |
| `parakeet-v3-ort-local` | `decoder_joint-model.int8.onnx` | 53648619 | `4b26676750d249071b24824d81744439e157a1771509d281403a4598db12be8d` |
| `parakeet-v3-ort-local` | `vocab.txt` | 93939 | `d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d` |

Include the pinned `vocab.txt` from Voicetypr's own-U8 model, as specified by
`src-tauri/src/parakeet/onnx/download.rs`. Write `.verified-revision` with
`own-w7-mse-v1` in the compact folder and `own-u8-v3-v1` in the local ORT
folder. Put `"labs_own_parakeet_v3": true` in the test profile's `settings`
store and restart the beta. Turn it off by removing the key or setting it to
`false` with the app stopped. Generic settings saves preserve the stored key.

The first load verifies both packages. If verification or loading fails, use
ORT for subsequent takes without rehashing or retrying the own model each time.
Restart the beta after repairing the local packages. The slot holds the selected backend
for the take and discards results from cancelled or superseded generations.
Only ORT can substitute, before inference. A failed or cancelled inference is
not retried in another engine. With the pilot admitted, check the single numeric
counter line for each take to see the selected outcome and worker placement.

Once the own-U8 hosted manifest exists, its normal verified V3 folder can
serve as the comparator instead. Until the compact hosted source is configured,
the app will not download it. The model is a Voicetypr conversion of NVIDIA
Parakeet TDT 0.6B V3, used under CC BY 4.0; the compact encoding preserves the
converted values. Do not copy model files, audio, transcript rows or logs with
private content to Git or shared CI artifacts.

## What CI and hardware prove

Native CI runs the miniature ORT decoder fixture and worker/loader contracts.
The pilot PR compares an unsigned NSIS build to the exact base with the same
sidecar files and build flags. A cold-load RSS result requires the real verified
compact pack in a controlled Windows CI-local directory; the CI receipt says
unavailable if none is provided. Fixture sizes are not substitutes for RSS.
Signed installer, real flag-on dictation, CPU placement on Windows, and the
pinned Ryzen MSE timing pair remain hardware checks.
