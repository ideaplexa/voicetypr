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

for arg in "$@"; do
    case "$arg" in
        --clean)
            CLEAN_BUILD=true
            ;;
        --if-stale)
            IF_STALE=true
            ;;
        debug|release)
            BUILD_CONFIG="$arg"
            ;;
        *)
            echo "❌ Unknown argument: $arg"
            echo "Usage: $0 [debug|release] [--clean] [--if-stale]"
            exit 1
            ;;
    esac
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

# Determine Rust target triple (Tauri expects this format)
ARCH=$(uname -m)
if [ "$ARCH" = "arm64" ]; then
    ARCH="aarch64"
fi

# Map to Rust target triple
case "$(uname -s)" in
    Darwin)
        TARGET_TRIPLE="${ARCH}-apple-darwin"
        ;;
    Linux)
        TARGET_TRIPLE="${ARCH}-unknown-linux-gnu"
        ;;
    MINGW*|MSYS*|CYGWIN*)
        TARGET_TRIPLE="${ARCH}-pc-windows-msvc"
        ;;
    *)
        echo "❌ Unsupported platform: $(uname -s)"
        exit 1
        ;;
esac

echo "🖥️  Target triple: $TARGET_TRIPLE"

OUTPUT_PATH="$DIST_DIR/parakeet-sidecar-$TARGET_TRIPLE"
# What this script last built at OUTPUT_PATH, "<config> <sha256>"; its mtime is the
# build's end. Cargo does not watch it.
STAMP_PATH="$OUTPUT_PATH.build"

# --if-stale (build.rs): tauri-build watches OUTPUT_PATH, and a SwiftPM relink here
# makes the next cargo run rebuild voicetypr_lib. Skip only when OUTPUT_PATH is this
# configuration's own build and no input changed since that build.
sidecar_is_current() {
    local newer
    [ -f "$OUTPUT_PATH" ] && [ -f "$STAMP_PATH" ] || return 1
    [ "$(cat "$STAMP_PATH")" = "$BUILD_CONFIG $(shasum -a 256 < "$OUTPUT_PATH" | cut -d ' ' -f 1)" ] || return 1
    newer=$(find "$SCRIPT_DIR/Sources" "$SCRIPT_DIR/Package.swift" "$SCRIPT_DIR/Package.resolved" \
        "$SCRIPT_DIR/build.sh" -newer "$STAMP_PATH") || return 1
    [ -z "$newer" ]
}

if [ "$IF_STALE" = true ] && sidecar_is_current; then
    echo "✅ $BUILD_CONFIG sidecar is up to date: $OUTPUT_PATH"
    exit 0
fi

# Keep Swift scratch space on this volume instead of the system disk.
export TMPDIR="$TMP_DIR"
mkdir -p "$TMPDIR"

# Build Swift package
echo "🏗️  Compiling Swift package..."
cd "$SCRIPT_DIR"
swift build -c "$BUILD_CONFIG" ${SCRATCH_ARGS[@]+"${SCRATCH_ARGS[@]}"}

# Create dist directory
mkdir -p "$DIST_DIR"

# Copy binary with correct name for Tauri
# Ask the active SwiftPM build system where it wrote this configuration.
# Swift Build can leave older .build/debug or .build/release products in place.
BIN_DIR=$(swift build -c "$BUILD_CONFIG" ${SCRATCH_ARGS[@]+"${SCRATCH_ARGS[@]}"} --show-bin-path)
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

# Verify binary
echo "🔍 Verifying binary..."
if response=$(echo '{"type":"status"}' | "$OUTPUT_PATH" 2>/dev/null) && grep -q '"type"' <<< "$response"; then
    echo "✅ Binary verification successful!"
else
    echo "Binary verification failed" >&2
    exit 1
fi

printf '%s %s\n' "$BUILD_CONFIG" "$(shasum -a 256 < "$OUTPUT_PATH" | cut -d ' ' -f 1)" > "$STAMP_PATH"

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
