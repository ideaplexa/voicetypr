# voicetypr-speech

Standard-library-only speech contracts. The host owns recording, storage,
clocks and scheduling. No platform APIs or engine dependencies.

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
