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

`ci.sh faults` requires a disposable GitHub-hosted runner. `fault-disk`
simulates ENOSPC at WAV open, 15 s into about 115 s of speech, at finalize,
and at History save. The debug app's file log sink also returns ENOSPC. A
separate write returns EIO after 15 s, then allows the header to finalize.
No real volume is filled.

The runner reads the sample counts from the pinned FLAC headers. The debug
app compares the stopped WAV sample by sample against the input feed; silence
after a gap cannot substitute for lost speech. The two write failures must
report `kept.incomplete.disk_full` and `kept.incomplete.write_failed`
respectively (the single incomplete-recovery card stating the cause), no returned
text or delivery, and exactly 720,000 matching samples. Each must leave one
`incomplete` record for the same generation, retry-ready now and 10.5 minutes
later (`dictate kept --json`). The open failure must report disk loss, not a
generic microphone error. The CLI cannot observe an actual paste.

Only the write failures and History test opt into `--persist`, which enables
the disposable profile's normal retention policy, not unconditional saving.
Successful recording copies are off. Failed takes can persist until the VM
is discarded. The separate ordinary rows check for no History or recordings.
Outside the debug `com.ideaplexa.voicetypr.rccheck` profile, fault injection,
persistence and the kept-list probe are disabled.

`fault-hang` (macOS) copies the debug executable beside `fake-parakeet.py`
in a temporary home. It exercises 16 s delays after idle, during a long take
and at the final, worker exit, and cancellation while a final is pending.
The delayed reply targets the original pipe; a closed pipe and a stale reply
that was sent are distinct observations. The next take must return its own
marker exactly once. This is a protocol test, not a speech-accuracy measure.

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
