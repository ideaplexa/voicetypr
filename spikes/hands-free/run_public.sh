#!/bin/zsh
# Throwaway spike (VOIC-29): run every public-corpus stream once per speaker model, single-threaded, one at a time.
H=/Volumes/1tb-drive/developer/oss/.voic29-handsfree; B=$H/bin/hands-free-spike; V=$H/models/silero_vad.onnx
O=$H/work/out; mkdir -p $O
for m in 3dspeaker_speech_campplus_sv_en_voxceleb_16k nemo_en_titanet_small; do
  S=$H/models/$m.onnx
  for mt in ES2011a ES2011b IS1009a IS1009b; do
    $B run --vad $V --spk $S --threshold 2 --dump-emb --in $H/data/ami/$mt.Array1-01.wav > $O/ami_${mt}_$m.jsonl
    for f in $H/work/ami/${mt}_?_enroll.list; do
      [[ $(wc -l < $f) -ge 2 ]] || continue
      $B enroll --spk $S --list $f --clip 8 --out ${f%.list}_$m.emb 2>/dev/null
    done
  done
  $B run --vad $V --spk $S --threshold 2 --dump-emb --gap 1 --list $H/work/libri/impostor.list > $O/imp_$m.jsonl
  for f in $H/work/libri/enroll_*.list; do
    s=${${f:t}#enroll_}; s=${s%.list}
    $B enroll --spk $S --list $f --clip 10 --out $H/work/libri/enroll_${s}_$m.emb 2>/dev/null
    $B run --vad $V --spk $S --enroll $H/work/libri/enroll_${s}_$m.emb --threshold 2 --gap 2 --list $H/work/libri/owner_$s.list > $O/owner_${s}_$m.jsonl
    $B run --vad $V --spk $S --enroll $H/work/libri/enroll_${s}_$m.emb --threshold 2 --in $H/work/libri/owner_tv_$s.wav > $O/owner_tv_${s}_$m.jsonl
  done
done
echo done
