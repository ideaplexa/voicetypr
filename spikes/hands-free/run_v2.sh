#!/bin/zsh
# Throwaway spike (VOIC-29), second pass with the rolling-check state machine (hfs2).
H=/Volumes/1tb-drive/developer/oss/.voic29-handsfree; B=$H/bin/hfs2; V=$H/models/silero_vad.onnx
O=$H/work/out2; mkdir -p $O
C=3dspeaker_speech_campplus_sv_en_voxceleb_16k; T=nemo_en_titanet_small
# A) other voices only: every rolling check dumped (owner-free), for false starts per hour
for m in $C $T; do
  $B run --vad $V --spk $H/models/$m.onnx --threshold 2 --dump-emb --gap 1 --list $H/work/libri/impostor.list > $O/imp_$m.jsonl
  for mt in ES2011a ES2011b IS1009a IS1009b; do
    $B run --vad $V --spk $H/models/$m.onnx --threshold 2 --dump-emb --in $H/data/ami/$mt.Array1-01.wav > $O/amidump_${mt}_$m.jsonl
  done
done
# B) AMI owners, real state machine
for th in 0.5 0.55; do
  for e in $H/work/ami/*_enroll_$C.emb; do
    b=${e:t}; mt=${b%%_*}; s=${${b#*_}%%_*}
    $B run --vad $V --spk $H/models/$C.onnx --enroll $e --threshold $th --in $H/data/ami/$mt.Array1-01.wav > $O/ami_${mt}_${s}_$th.jsonl
  done
done
# C, D) LibriSpeech owners: with a TV on, and clean (pre-roll 1.0 and 0.5)
for e in $H/work/libri/enroll_*_$C.emb; do
  s=${${e:t}#enroll_}; s=${s%%_*}
  for th in 0.5 0.55; do
    $B run --vad $V --spk $H/models/$C.onnx --enroll $e --threshold $th --in $H/work/libri/owner_tv_$s.wav > $O/tv_${s}_$th.jsonl
  done
  for pr in 1.0 0.5; do
    $B run --vad $V --spk $H/models/$C.onnx --enroll $e --threshold 0.5 --preroll $pr --gap 2 --list $H/work/libri/owner_$s.list > $O/clean_${s}_pr$pr.jsonl
  done
done
echo done
