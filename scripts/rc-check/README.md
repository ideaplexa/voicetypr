# RC check: the real dictation pipeline from a file

`voicetypr dictate take` plays an audio file as the microphone through the
running app's own dictation path and prints the text and every stage's timing
as one JSON line, with no window, focus change, paste, clipboard write, History
row or audio device. `rc-check.mjs` runs the release rows on top of it.

## Against the installed app

Turn on Settings → Recording → "Start from the command line" first (it is off
by default; the app refuses every `dictate` request without it).

```bash
node scripts/rc-check/fetch-clips.mjs --out ~/.cache/voicetypr-rc-check
node scripts/rc-check/rc-check.mjs \
  --bin /Applications/Voicetypr.app/Contents/MacOS/voicetypr \
  --clips ~/.cache/voicetypr-rc-check --engines installed \
  --rows single,back-to-back,cancel,long
# MOI-1686-style stall after idle (10 minutes by default):
node scripts/rc-check/rc-check.mjs --bin ... --clips ... --rows idle --idle-minutes 10
# Soak: a take every 1-15 random minutes for an hour (replay with --seed):
node scripts/rc-check/rc-check.mjs --bin ... --clips ... --rows soak --soak-minutes 60
```

Keep the clips outside `~/Desktop`, `~/Documents` and `~/Downloads`. The app
never opens the file: the CLI decodes it and sends the samples.

## Against your own build

```bash
ID=com.ideaplexa.voicetypr.rccheck
(cd src-tauri && TAURI_CONFIG="{\"identifier\":\"$ID\"}" cargo build --bin voicetypr)
node scripts/rc-check/seed-profile.mjs --identifier $ID --engine parakeet --model parakeet-tdt-0.6b-v2 --live-preview
python3 -I scripts/real-speech/trial_stub.py --port 4025 &
VOICETYPR_API_URL=http://127.0.0.1:4025/api/v1 node scripts/rc-check/rc-check.mjs \
  --bin src-tauri/target/debug/voicetypr --launch --clips <clips> --engines installed
```

`--launch` starts the build, waits for it to answer and stops it by its pid at
the end. `--inject-stall-ms 2000` (debug builds only) stalls every take's
engine stage, to prove the bounds catch a stall. CI runs `ci.sh`.

## Fault rows (debug builds, CI)

`ci.sh faults` runs them on every CI build. `fault-disk` fills the disk at the
capture file's open, 15 s into a 117 s take, at its finalize and at the History
write with log writes failing too, and makes one write fail with a plain I/O
error 15 s in, after which writes and the finalize work again (`--fault`,
`--persist`). A take counts as a success only when its file physically holds
all the audio the runner fed plus the 300 ms tail (the clip lengths, never the
app's own figure; a length cannot show a gap in the middle, which these faults
never make). A take that lost audio must name the loss
in its stop result (`note.disk_full`, `note.write_failed` or
`refused.disk_full`), return no text and no delivered outcome, and keep exactly
the 15 s written as one retry-ready `incomplete` take, still there 10.5 minutes
later (`voicetypr dictate kept --json`). Each take ends once and the next take
returns text. The runner cannot see a paste; that stays with the stop and
delivery tests. `fault-hang` (macOS) puts
`fake-parakeet.py` in the Parakeet sidecar's place: its first inference after a
load or after 20 s without one waits 16 s. A take after 35 s idle and a 62 s
take must not pay that wait after the stop; a sidecar that dies mid-final, a
16 s final, and a 16 s final cancelled while it waits (its answer then comes
late) must each end once, and every next take must
get its own text. Release builds ignore `--fault` and `--persist`.

## Output

One line per take: `row`, `take`, `engine`, `model`, `ended` (text,
no_text, cancelled, timed_out, or the refusal), `stages` in ms (`start_ms`,
`first_audio_ms`, `audio_ms`, `stop_ms`, `prepare_ms`, `queue_ms`,
`inference_ms`, `formatting_ms`, `stop_to_text_ms`), `preview_events`,
`outcomes` (what the take would have shown, by kind), `ref_words`, `hyp_words`,
`wer`, `ok` and `fails`. Then a summary line; exit 1 when any take failed.

Bounds live in `bounds.json` (Apple silicon, the founder's Mac) and
`bounds.ci.json` (shared runners). A rule applies when its `engines`,
`platforms` and `audio_ms_below` filters match; a `warm_only` rule skips a
cold take (`cold: true`): the first take of each engine and model in a run,
which may load the model (on a new profile, compile it). A take also fails
when it ran on another engine than `--engines` asked for.

## Clips

LibriSpeech test-clean (CC BY 4.0; Panayotov, Chen, Povey and Khudanpur,
"LibriSpeech: an ASR corpus based on public domain audio books", ICASSP 2015),
fetched one row at a time from the Hugging Face datasets-server and checked
against the hashes in `clips.json`. Never commit them; never use the
founder's or a customer's audio.
