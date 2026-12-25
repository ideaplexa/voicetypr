# voicetypr-speech

Portable speech contracts. The host owns recording, storage and clocks. No
platform APIs or engine dependencies; the only dependency is Tokio, for the
engine slot's lifecycle gate and blocking load/unload.

- `SealedCapture::pcm16k_mono` seals normalized signed PCM for cheap shared
  reads. Check `MAX_PCM_SAMPLES` before decoding large inputs. On
  `CaptureError::SpillRequired`, use `SealedCapture::file` with a durable
  host-owned file. The crate never opens or deletes files.
- `SampleCoverage` counts samples on one timeline; the cutoff is exclusive.
  Use the same timeline for the candidate's acknowledged prefix.
- Snapshot a `RecognitionPlan` before dispatch. Pass the candidate's actual
  plan and terminal status to `validate_candidate_final` with live cancellation,
  supersession, speech and timing facts at selection. A rejection means the
  candidate cannot replace the authoritative decode.
- `chunking::split` cuts 16 kHz mono PCM into overlap-free chunks of at most
  30 seconds, preferring sustained quiet and falling back to 15-second cuts.
- `engine::EngineSlot` owns one local model through load, warm, admit, decode,
  cancel, unload and terminal shutdown. Hold the host's load gate across
  `load` + `admit` and `unload_if_holding`; decode on a blocking thread through
  `Admitted::lock`, polling `Admitted::is_cancelled`.
