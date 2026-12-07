# Hands-free spike (VOIC-29 / MOI-1292), throwaway

Not product code. It shows the hands-free shape running on real speech.

```
mic callback --(lock-free SPSC ring: no alloc, no lock, no block)--> listener thread
listener: Armed (1 s pre-roll ring, memory only)
          -> Listening (a voice; owner not confirmed; speaker check on the last 1 s, every 0.5-1 s)
          -> Take (owner confirmed; the audio from 1 s before the voice began is kept)
          -> Armed (1.2 s of silence, or the owner not heard for 2.5 s while others talk on)
```

- `src/main.rs`: the listener. A file is fed through the same 10 ms callback a cpal stream would call
  (`--realtime` paces it at wall-clock speed). Silero VAD (MIT) and the speaker models run on
  ONNX Runtime through sherpa-rs (MIT; sherpa-onnx Apache-2.0). It writes events as JSON lines;
  it writes audio only with `--takes-dir`, and never writes text.
- `prep_libri.py`, `prep_ami.py`: evaluation streams from LibriSpeech dev-clean and AMI far-field
  meetings (both CC BY 4.0).
- `run_public.sh` (first pass), `run_v2.sh` (rolling checks), `analyze.py`, `analyze2.py`, `evalcore.py`:
  measurements. They print counts and rates only.
- `kws_false_alarms.py`: false wake-ups per hour for a wake phrase (sherpa-onnx zipformer KWS, Apache-2.0).
- `demo_scene.py`: one real-speech scene (another person, the owner, another person, the owner again)
  for a `--realtime` run.

## Run

```sh
# build (crew rules: shared target dir, -j 3)
cargo build --release -j 3
# models: silero_vad.onnx, 3dspeaker_speech_campplus_sv_en_voxceleb_16k.onnx, nemo_en_titanet_small.onnx from
# https://github.com/k2-fsa/sherpa-onnx/releases (asr-models, speaker-recongition-models, kws-models)
hands-free-spike enroll --spk campplus.onnx --clip 10 --in a.wav --in b.wav --in c.wav --out me.emb
hands-free-spike run --vad silero_vad.onnx --spk campplus.onnx --enroll me.emb --threshold 0.5 \
  --step 0.5 --lookback 1.5 --realtime --takes-dir takes --in scene.wav
```
