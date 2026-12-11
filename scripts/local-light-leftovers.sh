#!/usr/bin/env bash
# Does the macOS Local Light route leave files on the user's disk?
# Runs the built Parakeet sidecar through a cold Core ML load of the shipped
# tagger.mlmodelc, one take and the idle unload, then shutdown, and lists every
# file the run left under the process's temp folder, the per-user temp and
# cache folders, and ~/Library/Caches; then launches the sidecar once more
# (its launch sweep) and checks that its cache folder is gone. Writes a JSON
# receipt: names and sizes only, never ids, probabilities or text.
# Usage: TMPDIR=<scratch> scripts/local-light-leftovers.sh <sidecar> <install_dir> <receipt.json>
# <install_dir> holds tagger.mlmodelc. The sidecar runs under its own unique
# name so caches keyed by process name are attributable to this run alone.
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
mkdir -p "$ptmp"
cp "$sidecar" "$probe"
user_temp=$(getconf DARWIN_USER_TEMP_DIR); user_temp=${user_temp%/}
user_cache=$(getconf DARWIN_USER_CACHE_DIR); user_cache=${user_cache%/}
caches="$HOME/Library/Caches"
pid=""
cleanup() {
  if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then kill "$pid" 2>/dev/null || true; fi
  rm -rf "$work"
  rm -rf "${caches:?}/$name"
}
trap cleanup EXIT

marker="$work/marker"
touch "$marker"
sleep 1

# label<TAB>relative path<TAB>bytes for each file or folder changed since the marker.
changed() {
  local label=$1 root=$2 depth=$3
  [ -d "$root" ] || return 0
  find "$root" -mindepth 1 -maxdepth "$depth" -newer "$marker" ! -path "$work" ! -path "$work/*" 2>/dev/null |
    while IFS= read -r p; do printf '%s\t%s\t%s\n' "$label" "${p#"$root"/}" "$(du -sk "$p" 2>/dev/null | cut -f1)"; done |
    sed "s/$(id -un)/<user>/g"
}
snapshot() {
  changed process_tmpdir "$ptmp" 64
  changed user_temp "$user_temp" 2
  find "$user_temp" -newer "$marker" \( -name '*.mlmodelc' -o -name '*.mlpackage' -o -name '*e5rt*' \) 2>/dev/null |
    while IFS= read -r p; do printf 'user_temp_model\t%s\t%s\n' "${p#"$user_temp"/}" "$(du -sk "$p" | cut -f1)"; done
  changed user_cache "$user_cache" 2
  changed probe_caches "$caches/$name" 64
  changed caches_top "$caches" 1
  changed e5rt_global "$caches/com.apple.e5rt.e5bundlecache" 3
}
as_json() {
  awk -F'\t' 'BEGIN { printf "[" } { gsub(/"/, "", $2); printf "%s{\"root\":\"%s\",\"entry\":\"%s\",\"kib\":%d}", (NR > 1 ? "," : ""), $1, $2, $3 } END { printf "]" }'
}
# Model-sized files the run left that are attributable to it.
left_by_run() {
  snapshot | awk -F'\t' '$1 == "process_tmpdir" || $1 == "user_temp_model" || $1 == "probe_caches"' |
    awk -F'\t' '{ if ($3 > 64) n++ } END { print n + 0 }'
}

mkfifo "$work/in"
TMPDIR="$ptmp/" "$probe" < "$work/in" > "$work/out" 2> "$work/err" &
pid=$!
exec 3> "$work/in"

lines() { wc -l < "$work/out" | tr -d ' '; }
# Sends one line and prints the type of the next response.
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

request="{\"type\":\"light_tag\",\"model_path\":\"$model\",\"input_ids\":[2,1000,2000,3000,1],\"idle_seconds\":$idle}"
first=$(ask "$request")
start=$(date +%s)
reply=$first; polls=0
while [ "$reply" = light_warming ] && [ $(( $(date +%s) - start )) -lt 120 ]; do
  sleep 0.2; reply=$(ask "$request"); polls=$((polls + 1))
done
after_take=$(snapshot | as_json)

waited=0
until grep -q 'light: model unloaded after idle' "$work/err"; do
  sleep 0.5; waited=$((waited + 1))
  [ "$waited" -lt 60 ] || break
done
unloaded=$(grep -c 'light: model unloaded after idle' "$work/err" || true)
after_unload=$(snapshot | as_json)

printf '{"type":"shutdown"}\n' >&3
exec 3>&-
wait "$pid" || true
pid=""
sleep 1
after_exit=$(snapshot | as_json)
left=$(left_by_run)
bnnsir=$(find "$caches/$name" -name '*.bnnsir' 2>/dev/null | wc -l | tr -d ' ')
probe_cache_left=$( [ -d "$caches/$name" ] && du -sk "$caches/$name" | cut -f1 || echo 0)
tmp_left=$(find "$ptmp" -mindepth 1 | wc -l | tr -d ' ')
printf '{"type":"shutdown"}\n' | TMPDIR="$ptmp/" "$probe" > /dev/null 2>&1 || true
folder_after_relaunch=$( [ -e "$caches/$name" ] && echo true || echo false)

cat > "$receipt" <<EOF
{"probe":"local-light-leftovers","date":"$(date -u +%Y-%m-%dT%H:%M:%SZ)","macos":"$(sw_vers -productVersion)","sidecar_sha256":"$(shasum -a 256 "$sidecar" | cut -d' ' -f1)","weights_sha256":"$(shasum -a 256 "$model/weights/weight.bin" | cut -d' ' -f1)","idle_seconds":$idle,"first_reply":"$first","take_reply":"$reply","warming_polls":$polls,"idle_unload_logged":$unloaded,"process_tmpdir_entries_after_exit":$tmp_left,"probe_cache_kib_after_exit":$probe_cache_left,"compiled_programs_after_exit":$bnnsir,"cache_folder_after_relaunch":$folder_after_relaunch,"pass":$( [ "$folder_after_relaunch" = false ] && [ "$reply" = light_probs ] && [ "$unloaded" -ge 1 ] && [ "$left" -eq 0 ] && [ "$bnnsir" -eq 0 ] && [ "$tmp_left" -eq 0 ] && echo true || echo false),"changed_after_take":$after_take,"changed_after_unload":$after_unload,"changed_after_exit":$after_exit}
EOF
echo "first=$first take=$reply polls=$polls unloaded=$unloaded tmp_left=$tmp_left probe_cache_kib=$probe_cache_left compiled_programs=$bnnsir left=$left folder_after_relaunch=$folder_after_relaunch"
grep -q '"pass":true' "$receipt"
