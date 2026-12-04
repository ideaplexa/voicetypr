# Real-speech replay data

`fleurs-replay.jsonl` holds, for 800 sentences of the FLEURS test split
(revision `70bb2e84b976b7e960aa89f1c648e09c59f894dd`, 100 per language in
English, German, French, Spanish, Italian, Portuguese, Dutch and Polish, ids in
`scripts/real-speech/fleurs-clips.json`):

- `reference`: the FLEURS cased, punctuated transcription (`raw_transcription`), unchanged.
- `outputs`: what Voicetypr's on-device engines (Whisper large-v3, Whisper
  large-v3-turbo, Parakeet V3, Nemotron 3.5) wrote for the matching FLEURS
  recording, from the VOIC-25 run of 28 Nov 2026.

FLEURS: Conneau et al., "FLEURS: Few-shot Learning Evaluation of Universal
Representations of Speech", arXiv:2205.12446, Google, licensed
[CC-BY-4.0](https://creativecommons.org/licenses/by/4.0/). Changes: only the
text is kept (no audio), and engine transcriptions are added. The tests derive
mutated sentences from the references at run time; none are stored.

`spoken-punctuation-controls.jsonl` is invented text written for these tests.
The two `*-baseline.json` files hold counts and case ids only. How the tests
use them: `scripts/real-speech/README.md`.
