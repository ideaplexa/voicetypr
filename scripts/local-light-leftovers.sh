#!/usr/bin/env bash
# What does the macOS Local Light route leave on the user's disk?
# Runs the built Parakeet sidecar through cold Core ML loads of the shipped
# tagger.mlmodelc, a take and the idle unload each, and checks:
#  - no temp copy: the process temp folder and the per-user temp folder get no
#    model copies (the sidecar never compiles a model);
#  - Core ML's own compiled entry (e5rt bundle cache, ~/Library/Caches/<process>)
#    is kept once for the tagger in use: one entry after a load, still one after
#    a relaunch, still one after a load of a second copy of the tagger (the
#    older entry is swept), and none once that copy is gone (launch sweep), with
#    the emptied folders removed.
# Writes a JSON receipt: names, sizes and counts only, never ids, probabilities
# or text.
# The second copy is an APFS clone (no extra space) at another path.
# Usage: TMPDIR=<scratch> scripts/local-light-leftovers.sh <sidecar> <install_dir> <receipt.json>
# <install_dir> holds tagger.mlmodelc. The sidecar runs under its own unique
# name so caches keyed by process name belong to this run alone.
set -euo pipefail

if [ "$#" -ne 3 ]; then echo "usage: $0 <sidecar> <install_dir> <receipt.json>" >&2; exit 2; fi
sidecar=$1; model="$2/tagger.mlmodelc"; receipt=$3
[ -x "$sidecar" ] || { echo "sidecar not found" >&2; exit 2; }
[ -f "$model/weights/weight.bin" ] || { echo "tagger.mlmodelc not found" >&2; exit 2; }
[ -n "${TMPDIR:-}" ] || { echo "export TMPDIR first" >&2; exit 2; }

idle=2
work=$(mktemp -d "${TMPDIR%/}/light-leftovers.XXXXXX")
name="vt-light-probe-$$"
probe="$work/$name"
ptmp="$work/tmp"
mkdir -p "$ptmp" "$work/copy"
cp "$sidecar" "$probe"
second="$work/copy/tagger.mlmodelc"
cp -cR "$model" "$second"
user_temp=$(getconf DARWIN_USER_TEMP_DIR); user_temp=${user_temp%/}
user_cache=$(getconf DARWIN_USER_CACHE_DIR); user_cache=${user_cache%/}
cache="$HOME/Library/Caches/$name"
pid=""
cleanup() {
  if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then kill "$pid" 2>/dev/null || true; fi
  rm -rf "$work" "${cache:?}"
}
trap cleanup EXIT

marker="$work/marker"
touch "$marker"
sleep 1

# Model-sized files (over 64 KiB) changed since the marker in the temp folders.
temp_copies() {
  { find "$ptmp" -mindepth 1 -size +128 2>/dev/null || true
    find "$user_temp" "$user_cache" -newer "$marker" \( -name '*.mlmodelc' -o -name '*.mlpackage' -o -name '*.bnnsir' \) 2>/dev/null || true
  } | wc -l | tr -d ' '
}
tagger_entries() {
  [ -d "$cache" ] || { echo 0; return; }
  find "$cache" -name '*.e5' -exec grep -l -a 'tagger.mlmodelc/model.mil' {} + 2>/dev/null | wc -l | tr -d ' '
}
cache_kib() { [ -d "$cache" ] && du -sk "$cache" | cut -f1 || echo 0; }

lines() { wc -l < "$work/out" | tr -d ' '; }
ask() {
  local before; before=$(lines)
  printf '%s\n' "$1" >&3
  local waited=0
  while [ "$(lines)" -le "$before" ]; do
    sleep 0.05; waited=$((waited + 1))
    [ "$waited" -lt 1200 ] || { echo timeout; return; }
  done
  sed -n "$((before + 1))p" "$work/out" | sed -E 's/.*"type" *: *"([a-z_]+)".*/\1/'
}
# One launch: cold load of $1, a take, the idle unload, shutdown. Prints
# "<first reply> <take reply> <unloaded>".
session() {
  rm -f "$work/in"; mkfifo "$work/in"
  TMPDIR="$ptmp/" "$probe" < "$work/in" > "$work/out" 2> "$work/err" &
  pid=$!
  exec 3> "$work/in"
  local request="{\"type\":\"light_tag\",\"model_path\":\"$1\",\"input_ids\":[2,1000,2000,3000,1],\"idle_seconds\":$idle}"
  local first reply start
  first=$(ask "$request"); reply=$first; start=$(date +%s)
  while [ "$reply" = light_warming ] && [ $(( $(date +%s) - start )) -lt 300 ]; do
    sleep 0.2; reply=$(ask "$request")
  done
  local waited=0
  until grep -q 'light: model unloaded after idle' "$work/err"; do
    sleep 0.5; waited=$((waited + 1)); [ "$waited" -lt 60 ] || break
  done
  printf '{"type":"shutdown"}\n' >&3
  exec 3>&-
  wait "$pid" || true
  pid=""
  local how; how=$(grep -o 'light: model loaded in [0-9]* ms ([a-z ]*)' "$work/err" | sed -E 's/.*\(([a-z ]+)\)/\1/' || true)
  echo "$first $reply $(grep -c 'light: model unloaded after idle' "$work/err" || true) ${how// /_}"
}
relaunch() { printf '{"type":"shutdown"}\n' | TMPDIR="$ptmp/" "$probe" > /dev/null 2>&1 || true; }

read -r first1 take1 unload1 load1 <<< "$(session "$model")"
after_load=$(tagger_entries); after_load_kib=$(cache_kib)
relaunch
after_relaunch=$(tagger_entries)
read -r first2 take2 unload2 load2 <<< "$(session "$model")"
after_reload=$(tagger_entries)
read -r first3 take3 unload3 load3 <<< "$(session "$second")"
after_second_copy=$(tagger_entries)
rm -rf "$second"
relaunch
after_copy_removed=$(tagger_entries)
folder_left=$( [ -e "$cache" ] && echo true || echo false)
copies=$(temp_copies)

pass=false
if [ "$take1" = light_probs ] && [ "$take2" = light_probs ] && [ "$take3" = light_probs ] \
  && [ "$unload1" -ge 1 ] && [ "$copies" -eq 0 ] && [ "$after_load" -eq 1 ] && [ "$after_relaunch" -eq 1 ] \
  && [ "$after_reload" -eq 1 ] && [ "$after_second_copy" -eq 1 ] && [ "$after_copy_removed" -eq 0 ] && [ "$folder_left" = false ]; then
  pass=true
fi
cat > "$receipt" <<EOF
{"probe":"local-light-leftovers","date":"$(date -u +%Y-%m-%dT%H:%M:%SZ)","macos":"$(sw_vers -productVersion)","sidecar_sha256":"$(shasum -a 256 "$sidecar" | cut -d' ' -f1)","weights_sha256":"$(shasum -a 256 "$model/weights/weight.bin" | cut -d' ' -f1)","idle_seconds":$idle,
"first_load":{"first_reply":"$first1","take_reply":"$take1","idle_unload_logged":$unload1,"load":"$load1"},
"tagger_entries_after_first_load":$after_load,"cache_kib_after_first_load":$after_load_kib,"tagger_entries_after_relaunch":$after_relaunch,
"second_load":{"first_reply":"$first2","take_reply":"$take2","load":"$load2"},"tagger_entries_after_second_load":$after_reload,
"load_of_a_second_copy":{"take_reply":"$take3","load":"$load3"},"tagger_entries_after_second_copy":$after_second_copy,
"tagger_entries_after_that_copy_is_removed_and_relaunch":$after_copy_removed,"cache_folder_left":$folder_left,
"temp_copies":$copies,"pass":$pass}
EOF
echo "pass=$pass loads=$load1/$load2/$load3 entries=$after_load,$after_relaunch,$after_reload,$after_second_copy,$after_copy_removed cache_kib=$after_load_kib copies=$copies folder_left=$folder_left"
[ "$pass" = true ]
