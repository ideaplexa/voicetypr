#!/bin/bash
set -e

# Swift Parakeet Sidecar Build Script
# Builds the Swift sidecar binary for Voicetypr following Tauri v2 sidecar conventions

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DIST_DIR="$SCRIPT_DIR/dist"

echo "🔨 Building Swift Parakeet Sidecar..."

# Determine build configuration
BUILD_CONFIG="release"
CLEAN_BUILD=false
IF_STALE=false
TARGET_TRIPLE_OVERRIDE=""
TARGET_TRIPLE_EXPLICIT=false

while [ "$#" -gt 0 ]; do
    case "$1" in
        --clean)
            CLEAN_BUILD=true
            ;;
        --if-stale)
            IF_STALE=true
            ;;
        --target)
            shift
            if [ "$#" -eq 0 ]; then
                echo "❌ --target requires a Rust target triple"
                echo "Usage: $0 [debug|release] [--clean] [--if-stale] [--target <rust-triple>]"
                exit 1
            fi
            TARGET_TRIPLE_OVERRIDE="$1"
            TARGET_TRIPLE_EXPLICIT=true
            ;;
        --target=*)
            TARGET_TRIPLE_OVERRIDE="${1#--target=}"
            TARGET_TRIPLE_EXPLICIT=true
            ;;
        debug|release)
            BUILD_CONFIG="$1"
            ;;
        *)
            echo "❌ Unknown argument: $1"
            echo "Usage: $0 [debug|release] [--clean] [--if-stale] [--target <rust-triple>]"
            exit 1
            ;;
    esac
    shift
done

echo "📦 Build configuration: $BUILD_CONFIG"

# PARAKEET_SWIFT_SCRATCH (optional) moves SwiftPM's build products and TMPDIR
# out of the checkout; unset keeps .build and .tmp beside this script.
# A relative value is taken relative to this script's directory.
SCRATCH_ARGS=()
if [ -n "${PARAKEET_SWIFT_SCRATCH:-}" ]; then
    case "$PARAKEET_SWIFT_SCRATCH" in
        /*) SCRATCH_DIR="$PARAKEET_SWIFT_SCRATCH" ;;
        *) SCRATCH_DIR="$SCRIPT_DIR/$PARAKEET_SWIFT_SCRATCH" ;;
    esac
    SCRATCH_ARGS=(--scratch-path "$SCRATCH_DIR")
    TMP_DIR="$SCRATCH_DIR/.tmp"
    if [ "$CLEAN_BUILD" = true ]; then
        echo "❌ --clean does not delete PARAKEET_SWIFT_SCRATCH ($SCRATCH_DIR); remove that folder yourself"
        exit 1
    fi
else
    TMP_DIR="$SCRIPT_DIR/.tmp"
fi

# Keep SwiftPM build products by default so local builds are incremental.
if [ "$CLEAN_BUILD" = true ]; then
    echo "🧹 Cleaning SwiftPM build products..."
    rm -rf "$SCRIPT_DIR/.build"
fi

# Determine host and target architectures. Rust names Apple Silicon aarch64;
# Swift, lipo, and the Mach-O slice name it arm64.
HOST_MACHINE=$(uname -m)
case "$HOST_MACHINE" in
    arm64|aarch64)
        HOST_MACHO_ARCH="arm64"
        HOST_TARGET_TRIPLE="aarch64-apple-darwin"
        ;;
    x86_64)
        HOST_MACHO_ARCH="x86_64"
        HOST_TARGET_TRIPLE="x86_64-apple-darwin"
        ;;
    *)
        echo "❌ Unsupported host architecture: $HOST_MACHINE"
        exit 1
        ;;
esac

# Tauri uses Rust target triples. An explicit flag wins, then the environment
# override, then the host triple so local developer workflows remain unchanged.
if [ "$TARGET_TRIPLE_EXPLICIT" = true ]; then
    TARGET_TRIPLE="$TARGET_TRIPLE_OVERRIDE"
else
    TARGET_TRIPLE="${PARAKEET_TARGET_TRIPLE:-$HOST_TARGET_TRIPLE}"
fi

case "$TARGET_TRIPLE" in
    aarch64-apple-darwin)
        SWIFT_ARCH="arm64"
        EXPECTED_MACHO_ARCH="arm64"
        ;;
    x86_64-apple-darwin)
        SWIFT_ARCH="x86_64"
        EXPECTED_MACHO_ARCH="x86_64"
        ;;
    *)
        echo "❌ Unsupported macOS target triple: $TARGET_TRIPLE"
        echo "Supported triples: aarch64-apple-darwin, x86_64-apple-darwin"
        exit 1
        ;;
esac

SWIFT_TRIPLE="${SWIFT_ARCH}-apple-macosx14.0"

echo "🖥️  Target triple: $TARGET_TRIPLE"
echo "🎯 Swift triple: $SWIFT_TRIPLE"

# Cross x86_64 verification executes the built sidecar through Rosetta 2.
# Fail before compiling when that execution environment is unavailable; the
# reverse direction cannot execute on an Intel host at all.
if [ "$EXPECTED_MACHO_ARCH" != "$HOST_MACHO_ARCH" ]; then
    if [ "$HOST_MACHO_ARCH" = "arm64" ] && [ "$EXPECTED_MACHO_ARCH" = "x86_64" ]; then
        if ! arch -x86_64 /usr/bin/true >/dev/null 2>&1; then
            echo "❌ Rosetta 2 is required to verify the x86_64 sidecar on this arm64 host" >&2
            echo "Install it with: softwareupdate --install-rosetta --agree-to-license" >&2
            exit 1
        fi
    else
        echo "❌ Cannot execute a $EXPECTED_MACHO_ARCH sidecar on a $HOST_MACHO_ARCH host for verification" >&2
        exit 1
    fi
fi

OUTPUT_PATH="$DIST_DIR/parakeet-sidecar-$TARGET_TRIPLE"
# What this script last built at OUTPUT_PATH, "<config> <sha256>"; its mtime is the
# build's end. Cargo does not watch it.
STAMP_PATH="$OUTPUT_PATH.build"

status_response_is_valid() {
    local response="$1"
    if command -v python3 >/dev/null 2>&1; then
        RESPONSE="$response" python3 -c 'import json, os, sys
try:
    payload = json.loads(os.environ.get("RESPONSE", ""))
except Exception:
    sys.exit(1)
sys.exit(0 if isinstance(payload, dict) and payload.get("type") == "status" else 1)' >/dev/null 2>&1
        return
    fi
    # -s: exactly one document, so a later "status" cannot hide earlier output.
    printf '%s' "$response" | jq -s -e 'length == 1 and (.[0] | type == "object" and .type == "status")' >/dev/null 2>&1
}

# Content-addressed cross-worktree cache: fresh git worktrees do not inherit the
# gitignored dist/ binary, so without a shared cache every worktree's first
# `cargo check`/`cargo test`/`cargo clippy` recompiles FluidAudio from scratch.
# Keyed by build config, Swift triple, Swift toolchain version, and sha256 of all
# sidecar build inputs. Local development only: CI and release builds always
# compile. Also disabled with --clean or PARAKEET_SWIFT_CACHE=0.
CACHE_ENABLED=false
CACHE_KEY=""
CACHE_ENTRY_DIR=""
if [ "$CLEAN_BUILD" = false ] && [ "${PARAKEET_SWIFT_CACHE:-1}" != "0" ] && [ -z "${CI:-}" ]; then
    SWIFT_VERSION_LINE=$(swift --version 2>/dev/null | head -n 1 || true)
    if [ -n "$SWIFT_VERSION_LINE" ] || [ -n "${PARAKEET_SWIFT_CACHE_DIR:-}" ]; then
        CACHE_BASE="${PARAKEET_SWIFT_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/voicetypr/parakeet-swift}"
        CACHE_KEY=$(
            {
                printf 'cache-v1\n%s\n%s\n%s\n' "$BUILD_CONFIG" "$SWIFT_TRIPLE" "$SWIFT_VERSION_LINE"
                (
                    cd "$SCRIPT_DIR"
                    {
                        for f in Package.swift Package.resolved build.sh; do
                            [ -f "$f" ] && printf '%s\n' "$f"
                        done
                        [ -d Sources ] && find Sources -type f | LC_ALL=C sort
                    } | while IFS= read -r rel; do
                        printf '%s %s\n' "$rel" "$(shasum -a 256 < "$rel" | cut -d ' ' -f 1)"
                    done
                )
            } | shasum -a 256 | cut -d ' ' -f 1
        )
        if [ -n "$CACHE_KEY" ]; then
            CACHE_ENABLED=true
            CACHE_ENTRY_DIR="$CACHE_BASE/$CACHE_KEY"
        fi
    fi
fi

# --if-stale (build.rs): tauri-build watches OUTPUT_PATH, and a SwiftPM relink here
# makes the next cargo run rebuild voicetypr_lib. Skip only when OUTPUT_PATH is this
# configuration's own build, no input changed since that build, and the Mach-O
# architecture belongs to this target rather than a previous host-arch build.
sidecar_is_current() {
    local newer actual_arch
    [ -f "$OUTPUT_PATH" ] && [ -f "$STAMP_PATH" ] || return 1
    [ "$(cat "$STAMP_PATH")" = "$BUILD_CONFIG $(shasum -a 256 < "$OUTPUT_PATH" | cut -d ' ' -f 1)" ] || return 1
    actual_arch=$(lipo -archs "$OUTPUT_PATH" 2>/dev/null) || return 1
    [ "$actual_arch" = "$EXPECTED_MACHO_ARCH" ] || return 1
    newer=$(find "$SCRIPT_DIR/Sources" "$SCRIPT_DIR/Package.swift" "$SCRIPT_DIR/Package.resolved" \
        "$SCRIPT_DIR/build.sh" -newer "$STAMP_PATH") || return 1
    [ -z "$newer" ]
}

restore_sidecar_from_cache() {
    local cached_bin cached_stamp expected_sha actual_sha actual_arch tmp_out response
    [ "$CACHE_ENABLED" = true ] || return 1
    cached_bin="$CACHE_ENTRY_DIR/parakeet-sidecar-$TARGET_TRIPLE"
    cached_stamp="$cached_bin.sha256"
    [ -f "$cached_bin" ] && [ -f "$cached_stamp" ] || return 1
    expected_sha=$(cat "$cached_stamp" 2>/dev/null) || return 1
    actual_sha=$(shasum -a 256 < "$cached_bin" | cut -d ' ' -f 1) || return 1
    [ -n "$expected_sha" ] && [ "$actual_sha" = "$expected_sha" ] || return 1
    actual_arch=$(lipo -archs "$cached_bin" 2>/dev/null) || return 1
    [ "$actual_arch" = "$EXPECTED_MACHO_ARCH" ] || return 1
    # Verify JSON status smoke on cached binary before installing into dist/.
    if ! command -v python3 >/dev/null 2>&1 && ! command -v jq >/dev/null 2>&1; then
        return 1
    fi
    response=$(printf '%s\n' '{"type":"status"}' | "$cached_bin" 2>/dev/null) || return 1
    status_response_is_valid "$response" || return 1

    mkdir -p "$DIST_DIR"
    tmp_out="$OUTPUT_PATH.tmp.$$"
    cp -p "$cached_bin" "$tmp_out"
    chmod +x "$tmp_out"
    mv -f "$tmp_out" "$OUTPUT_PATH"
    ln -sf "$(basename "$OUTPUT_PATH")" "$DIST_DIR/parakeet-sidecar"
    printf '%s %s\n' "$BUILD_CONFIG" "$actual_sha" > "$STAMP_PATH"
    return 0
}

save_sidecar_to_cache() {
    local sha="$1"
    local cached_bin tmp_bin tmp_stamp
    [ "$CACHE_ENABLED" = true ] || return 0
    mkdir -p "$CACHE_ENTRY_DIR" 2>/dev/null || return 0
    cached_bin="$CACHE_ENTRY_DIR/parakeet-sidecar-$TARGET_TRIPLE"
    tmp_bin="$cached_bin.tmp.$$"
    tmp_stamp="$cached_bin.sha256.tmp.$$"
    if cp -p "$OUTPUT_PATH" "$tmp_bin" 2>/dev/null; then
        chmod +x "$tmp_bin" 2>/dev/null || true
        printf '%s\n' "$sha" > "$tmp_stamp" 2>/dev/null || { rm -f "$tmp_bin" "$tmp_stamp"; return 0; }
        mv -f "$tmp_bin" "$cached_bin" 2>/dev/null || { rm -f "$tmp_bin" "$tmp_stamp"; return 0; }
        mv -f "$tmp_stamp" "$cached_bin.sha256" 2>/dev/null || rm -f "$tmp_stamp"
    fi
}

if [ "$IF_STALE" = true ] && sidecar_is_current; then
    echo "✅ $BUILD_CONFIG sidecar is up to date: $OUTPUT_PATH"
    exit 0
fi

if [ "$IF_STALE" = true ] && restore_sidecar_from_cache; then
    echo "♻️  Restored $BUILD_CONFIG sidecar from cache (${CACHE_KEY:0:12}): $OUTPUT_PATH"
    exit 0
fi

# The protocol smoke below needs a real JSON parser; fail before compiling.
if ! command -v python3 >/dev/null 2>&1 && ! command -v jq >/dev/null 2>&1; then
    echo "❌ python3 or jq is required to verify the sidecar's JSON status response" >&2
    exit 1
fi

# Keep Swift scratch space on this volume instead of the system disk.
export TMPDIR="$TMP_DIR"
mkdir -p "$TMPDIR"

# Build Swift package. --triple is explicit for native and cross builds so a
# host-default arm64 build can never be mistaken for an x86_64 cross build.
echo "🏗️  Compiling Swift package..."
cd "$SCRIPT_DIR"
# 0.18.8 exposes no switch for #909. Overlay its retry predicate at compile
# time, without editing the SwiftPM checkout or changing the first decode.
swift package "${SCRATCH_ARGS[@]}" resolve
TDT="${SCRATCH_DIR:-$SCRIPT_DIR/.build}/checkouts/FluidAudio/Sources/FluidAudio/ASR/Parakeet/SlidingWindow/TDT"
PIPELINE="$(cd "$TDT" && pwd -P)/AsrManager+Pipeline.swift"
OVERLAY="$TMPDIR/recovery-$SWIFT_TRIPLE"
mkdir -p "$OVERLAY"
grep -Fq '&& Self.shouldRecoverEmptyDecode(' "$PIPELINE" || {
    echo "FluidAudio recovery predicate changed; review the #909 guard" >&2
    exit 1
}
sed 's/&& Self.shouldRecoverEmptyDecode(/\&\& !Self.skipBlankRecovery \&\& Self.shouldRecoverEmptyDecode(/' "$PIPELINE" > "$OVERLAY/Pipeline.swift"
echo 'extension AsrManager { @TaskLocal public static var skipBlankRecovery = false }' >> "$OVERLAY/Pipeline.swift"
# FluidAudio's internal state and joint inference are file/module private.
# Apply the pinned diff to a scratch copy, never the shared SwiftPM checkout.
FILES=("$PIPELINE" "$OVERLAY/Pipeline.swift")
DECODER="$(dirname "$PIPELINE")/Decoder/TdtDecoderV3.swift"
if [ -d Sources/FluidAudioOverlay ]; then
    patch -s -f -F 0 -o - "$DECODER" < Sources/FluidAudioOverlay/Decoder.patch > "$OVERLAY/Decoder.swift"
    cat Sources/FluidAudioOverlay/*.swift >> "$OVERLAY/Decoder.swift"
    FILES+=("$DECODER" "$OVERLAY/Decoder.swift")
fi
PATCH_HASH="$(cat "$OVERLAY"/*.swift | shasum -a 256 | cut -d ' ' -f 1)"
VFS="$OVERLAY/overlay-$PATCH_HASH.json"
# JSON quoting also covers spaces and quotes in the scratch path.
if command -v python3 >/dev/null 2>&1; then
    python3 -c 'import json,sys
files = iter(sys.argv[1:])
print(json.dumps({"version":0,"roots":[{"type":"file","name":name,"external-contents":copy} for name,copy in zip(files,files)]}))' \
        "${FILES[@]}" > "$VFS"
else
    jq -n --args '{version:0,roots:[$ARGS.positional as $p | range(0; $p|length; 2) as $i |
        {type:"file",name:$p[$i],"external-contents":$p[$i+1]}]}' "${FILES[@]}" > "$VFS"
fi
swift build -c "$BUILD_CONFIG" "${SCRATCH_ARGS[@]}" --triple "$SWIFT_TRIPLE" \
    -Xswiftc -DVOICETYPR_TDT_GUARD -Xswiftc -vfsoverlay -Xswiftc "$VFS"

# Create dist directory
mkdir -p "$DIST_DIR"

# Copy binary with correct name for Tauri
# Ask the active SwiftPM build system where it wrote this configuration.
# Swift Build can leave older .build/debug or .build/release products in place.
BIN_DIR=$(swift build -c "$BUILD_CONFIG" "${SCRATCH_ARGS[@]}" --triple "$SWIFT_TRIPLE" --show-bin-path)
BUILD_PATH="$BIN_DIR/ParakeetSidecar"

if [ ! -f "$BUILD_PATH" ]; then
    echo "❌ Error: Binary not found at $BUILD_PATH"
    exit 1
fi

# Copy with Tauri-expected naming: parakeet-sidecar-$TARGET_TRIPLE
# tauri-build watches this file; a fresh mtime would rebuild voicetypr_lib on every cargo run.
if ! cmp -s "$BUILD_PATH" "$OUTPUT_PATH"; then
    cp -p "$BUILD_PATH" "$OUTPUT_PATH"
fi
echo "✅ Binary at: $OUTPUT_PATH"

# Make executable
chmod +x "$OUTPUT_PATH"

# Create symlink for Tauri's externalBin configuration
# Tauri expects to find "parakeet-sidecar" during bundling, but at runtime
# it will automatically append the target triple and look for the full name
SYMLINK_PATH="$DIST_DIR/parakeet-sidecar"
ln -sf "$(basename "$OUTPUT_PATH")" "$SYMLINK_PATH"
echo "🔗 Symlink created: parakeet-sidecar -> $(basename "$OUTPUT_PATH")"

# Verify binary architecture before executing it. The output must be one thin
# slice for the requested target; a universal or host-arch binary is a build
# failure, never a cache or verification success.
echo "🔍 Verifying binary..."
ACTUAL_ARCH=$(lipo -archs "$OUTPUT_PATH" 2>/dev/null || true)
if [ "$ACTUAL_ARCH" != "$EXPECTED_MACHO_ARCH" ]; then
    echo "❌ Binary architecture mismatch: expected thin $EXPECTED_MACHO_ARCH, got '${ACTUAL_ARCH:-unknown}'" >&2
    exit 1
fi

if response=$(printf '%s\n' '{"type":"status"}' | "$OUTPUT_PATH" 2>/dev/null) && status_response_is_valid "$response"; then
    echo "✅ Binary verification successful!"
else
    echo "Binary verification failed" >&2
    exit 1
fi

OUTPUT_SHA=$(shasum -a 256 < "$OUTPUT_PATH" | cut -d ' ' -f 1)
printf '%s %s\n' "$BUILD_CONFIG" "$OUTPUT_SHA" > "$STAMP_PATH"
save_sidecar_to_cache "$OUTPUT_SHA"

# Print size
SIZE=$(du -h "$OUTPUT_PATH" | cut -f1)
echo "📊 Binary size: $SIZE"

# List all binaries in dist
echo ""
echo "📁 Binaries in dist directory:"
ls -lh "$DIST_DIR"

echo ""
echo "🎉 Swift sidecar build complete!"
echo "   Binary: $OUTPUT_PATH"
echo "   Tauri will automatically resolve this when spawning 'parakeet-sidecar'"
