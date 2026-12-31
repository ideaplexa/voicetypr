#!/usr/bin/env bash
# Fail unless every whisper.cpp built under the given Cargo build directories was
# compiled with optimised MSVC Release flags (/O2 and NDEBUG). Without them cmake-rs
# leaves whisper.cpp at /Od, about ten times slower on the CPU (MOI-1322).
# Usage: scripts/check-whisper-release-flags.sh <cargo-build-dir>...
#   e.g. D:/b/app/release/build D:/b/vulkan/release/build
set -euo pipefail

if [ "$#" -eq 0 ]; then echo "::error::No build directories given"; exit 1; fi

status=0

check_project() {
  local project=$1 release optimization runtime options
  if [ ! -f "$project" ]; then echo "::error::$project not found"; status=1; return; fi
  release=$(tr -d '\r' < "$project" | awk 'index($0, "<ItemDefinitionGroup") && index($0, "Release|x64") { inside = 1 } inside { print } inside && index($0, "</ItemDefinitionGroup>") { inside = 0 }')
  optimization=$(printf '%s\n' "$release" | sed -n 's/.*<Optimization>\(.*\)<\/Optimization>.*/\1/p' | head -n 1)
  runtime=$(printf '%s\n' "$release" | sed -n 's/.*<RuntimeLibrary>\(.*\)<\/RuntimeLibrary>.*/\1/p' | head -n 1)
  options=$(printf '%s\n' "$release" | sed -n 's/.*<AdditionalOptions>%(AdditionalOptions) \(.*\)<\/AdditionalOptions>.*/\1/p' | head -n 1)
  echo "$project Release: Optimization=$optimization RuntimeLibrary=$runtime AdditionalOptions=$options"
  if [ "$optimization" != "MaxSpeed" ]; then echo "::error::$project: Release Optimization is '$optimization', not MaxSpeed"; status=1; fi
  if ! printf '%s\n' "$release" | grep -q ';NDEBUG;'; then echo "::error::$project: Release does not define NDEBUG"; status=1; fi
}

for root in "$@"; do
  found=0
  for build in "$root"/whisper-rs-sys-*/out/build; do
    cache="$build/CMakeCache.txt"
    [ -f "$cache" ] || continue
    found=$((found + 1))
    for lang in C CXX; do
      flags=$(sed -n "s/^CMAKE_${lang}_FLAGS_RELEASE:[A-Z]*=//p" "$cache" | tr -d '\r')
      echo "$build: CMAKE_${lang}_FLAGS_RELEASE=$flags"
      # CI uses dash-prefixed MSVC options. Local PowerShell builds use slashes.
      case " $flags " in *" -O2 "*|*" /O2 "*) ;; *) echo "::error::$build: CMAKE_${lang}_FLAGS_RELEASE lacks /O2"; status=1 ;; esac
      case " $flags " in *" -DNDEBUG "*|*" /DNDEBUG "*) ;; *) echo "::error::$build: CMAKE_${lang}_FLAGS_RELEASE lacks /DNDEBUG"; status=1 ;; esac
    done
    check_project "$build/ggml/src/ggml-cpu.vcxproj"
    check_project "$build/src/whisper.vcxproj"
  done
  if [ "$found" -eq 0 ]; then echo "::error::No whisper.cpp build found under $root"; status=1; fi
done
exit $status
