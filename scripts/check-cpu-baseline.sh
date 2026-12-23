#!/usr/bin/env bash
# Fail when a built x86-64 binary holds AVX-512 code above the pinned AVX2 baseline.
# Usage: scripts/check-cpu-baseline.sh <binary>...
# Functions named *avx512* (aws-lc's runtime-dispatched kernels, visible where the
# binary keeps symbols: about 73,000 zmm instructions in the Intel macOS app) are
# not counted. A build at the baseline then keeps 278 zmm instructions in the
# Windows app, 0 in the Vulkan sidecar and 20 in the Intel macOS app; ggml built
# for an AVX-512 machine adds about 11,000.
set -euo pipefail

MAX_ZMM=1000

if [ "$#" -eq 0 ]; then echo "::error::No binaries given"; exit 1; fi

objdump=$(command -v llvm-objdump || true)
if [ -z "$objdump" ] && command -v xcrun >/dev/null; then objdump=$(xcrun -f llvm-objdump 2>/dev/null || true); fi
if [ -z "$objdump" ] && [ -x "/c/Program Files/LLVM/bin/llvm-objdump.exe" ]; then objdump="/c/Program Files/LLVM/bin/llvm-objdump.exe"; fi
if [ -z "$objdump" ]; then echo "::error::llvm-objdump not found"; exit 1; fi

if command -v powershell >/dev/null; then
  echo "Build CPU: $(powershell -NoProfile -Command '(Get-CimInstance Win32_Processor).Name' | tr -d '\r')"
elif command -v sysctl >/dev/null; then
  echo "Build CPU: $(sysctl -n machdep.cpu.brand_string 2>/dev/null || echo unknown)"
fi

status=0
for bin in "$@"; do
  if [ ! -f "$bin" ]; then echo "::error::Binary not found: $bin"; exit 1; fi

  # Mach-O noiseless failure mode: an arm64 slice disassembles cleanly and has
  # zero x86 zmm registers, so architecture admission must happen before objdump.
  macho_gate=false
  if [ "$(uname -s 2>/dev/null || true)" = "Darwin" ]; then
    macho_gate=true
  elif command -v lipo >/dev/null 2>&1 && lipo -archs "$bin" >/dev/null 2>&1; then
    macho_gate=true
  fi
  if [ "$macho_gate" = true ]; then
    if ! archs=$(lipo -archs "$bin" 2>/dev/null); then
      echo "::error::$bin is not a thin x86_64 Mach-O binary"
      exit 1
    fi
    if [ "$archs" != "x86_64" ]; then
      echo "::error::$bin is not a thin x86_64 Mach-O binary (lipo -archs: $archs)"
      exit 1
    fi
  fi

  if ! counts=$("$objdump" -d --no-show-raw-insn "$bin" | awk '/^[0-9a-f]+ <.*>:/ { fn = $2 } /^ *[0-9a-f]+:/ { n++ } /%zmm/ { if (fn ~ /avx512/) d++; else z++ } END { print n + 0, z + 0, d + 0 }'); then
    echo "::error::llvm-objdump failed on $bin"; exit 1
  fi
  read -r total zmm dispatched <<< "$counts"
  if [ "$total" -eq 0 ]; then echo "::error::No instructions disassembled from $bin"; exit 1; fi
  echo "$bin: $zmm of $total instructions use zmm registers (allowance $MAX_ZMM; $dispatched more in *avx512* functions not counted)"
  if [ "$zmm" -gt "$MAX_ZMM" ]; then
    echo "::error::$bin contains AVX-512 code above the AVX2 baseline ($zmm zmm instructions); it would crash on CPUs without AVX-512"
    status=1
  fi
done
exit $status
