import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const read = (file) => fs.readFileSync(new URL(file, import.meta.url), 'utf8').replaceAll('\r\n', '\n');
const release = read('../workflows/release.yml');
const ci = read('../workflows/ci.yml');
const buildSh = read('../../sidecar/parakeet-swift/build.sh');
const buildRs = read('../../src-tauri/build.rs');
const cpuBaseline = read('../../scripts/check-cpu-baseline.sh');

function releaseJob(name) {
  const block = release.split(/(?=^  [\w-]+:)/m).find((part) => part.startsWith(`  ${name}:\n`));
  assert.ok(block, `Missing release job ${name}`);
  return block;
}

test('release Intel lane pilots depot-macos-26 cross-compile with fallbacks', () => {
  const inputs = release.split('env:')[0];
  assert.match(inputs, /      macos_intel_runner:\n/);
  assert.match(inputs, /description: 'Runner for build-macos-x86_64 \(depot-macos-26 or macos-15 cross-compile, or macos-15-intel native fallback\)'/);
  assert.match(inputs, /type: choice\n        options:\n          - depot-macos-26\n          - macos-15\n          - macos-15-intel/);

  const job = releaseJob('build-macos-x86_64');
  assert.ok(job.includes("runs-on: ${{ inputs.macos_intel_runner || 'depot-macos-26' }}"));
  assert.ok(job.includes("MACOSX_DEPLOYMENT_TARGET: '14.0'"));
  assert.ok(job.includes("OPUS_NO_PKG: '1'"));
  assert.ok(job.includes("if: runner.arch == 'ARM64'"));
  assert.ok(job.includes('arch -x86_64 /usr/bin/true'));

  const manualIntel = ci.split('  build-macos-intel:\n')[1];
  assert.ok(manualIntel, 'ci.yml keeps its manual Intel lane');
  assert.ok(manualIntel.includes('runs-on: macos-15-intel'));
  assert.match(ci, /include_intel/);
});

test('release Intel lane isolates x86_64 caches and hardens compiler-rt selection', () => {
  const job = releaseJob('build-macos-x86_64');

  assert.ok(job.includes('xcodebuild -version'));
  assert.ok(job.includes('xcrun --sdk macosx --show-sdk-build-version'));
  assert.ok(job.includes('swift --version'));
  assert.ok(
    job.includes(
      'key: parakeet-swift-${{ runner.os }}-x86_64-apple-darwin-${{ runner.arch }}-${{ steps.swift-toolchain.outputs.hash }}-',
    ),
  );
  assert.ok(
    job.includes(
      'parakeet-swift-${{ runner.os }}-x86_64-apple-darwin-${{ runner.arch }}-${{ steps.swift-toolchain.outputs.hash }}-',
    ),
  );
  assert.ok(job.includes('prefix-key: v0-rust-whisper-eager-v1-x86_64'));
  assert.ok(job.includes('env-vars: GGML CMAKE'));
  assert.ok(job.includes('workspaces: src-tauri'));

  assert.ok(job.includes('rustflags="--cfg voicetypr_vad_cpu_only_v1 --cfg voicetypr_whisper_eager_v1"'));
  assert.ok(job.includes('lipo -archs "$clang_runtime" | tr \' \' \'\\n\' | grep -qx x86_64'));
  assert.ok(job.includes('compiler-rt archive $clang_runtime lacks an x86_64 slice'));
  assert.ok(job.includes('echo "RUSTFLAGS=${RUSTFLAGS:+$RUSTFLAGS }$rustflags" >> "$GITHUB_ENV"'));
});

test('release Intel verification gates every packaged Mach-O binary before DMG notarization', () => {
  const job = releaseJob('build-macos-x86_64');
  const build = job.indexOf('name: Build Tauri app');
  const verify = job.indexOf('name: Verify x86_64 bundle before notarization');
  const notarize = job.indexOf('name: Notarize and verify DMG');
  assert.ok(build >= 0 && verify > build && notarize > verify, 'bundle verification must precede DMG notarization');

  const gate = job.slice(verify, notarize);
  for (const expected of [
    'machos=("$app"/Contents/MacOS/*)',
    'archs=$(lipo -archs "$bin" 2>/dev/null)',
    '[ "$archs" != "x86_64" ]',
    'libs=$(otool -L "$bin")\n',
    "grep -E '(/opt/homebrew/|/usr/local/(Cellar|opt|lib)/)' <<< \"$libs\"",
    'load_cmds=$(otool -l "$bin")\n',
    'LC_BUILD_VERSION',
    '[ "$minos" != "14.0" ]',
    'bash scripts/check-cpu-baseline.sh "$main" "$sidecar"',
    'codesign --verify --deep --strict "$app"',
    'flags=0x10000(runtime)',
    "plutil -extract 'com\\.apple\\.security\\.device\\.audio-input' raw -expect bool",
    '[ "$mic" = "true" ]',
  ]) {
    assert.ok(gate.includes(expected), `verification gate misses ${expected}`);
  }

  const notarization = job.slice(notarize);
  for (const kept of ['xcrun notarytool submit', 'xcrun stapler staple', 'spctl -a -t open', 'app.tar.gz']) {
    assert.ok(notarization.includes(kept), `notarization/packaging lost ${kept}`);
  }
});

test('release Apple Silicon lane requires a true boolean microphone entitlement', () => {
  const job = releaseJob('build-macos-aarch64');

  assert.ok(
    job.includes(
      "mic=$(plutil -extract 'com\\.apple\\.security\\.device\\.audio-input' raw -expect bool -o - - <<< \"$app_ent\") || mic=missing\n",
    ),
  );
  assert.ok(job.includes('[ "$mic" = "true" ] || { echo "::error::Voicetypr lost its microphone entitlement"; exit 1; }'));
  assert.ok(!/grep[^\n]*device\.audio-input/.test(job), 'key presence alone must not pass the gate');
  assert.ok(job.includes("MACOSX_DEPLOYMENT_TARGET: '14.0'"));
  assert.ok(job.includes("OPUS_NO_PKG: '1'"));
  assert.ok(job.includes('LC_BUILD_VERSION'));
  assert.ok(job.includes('[ "$minos" != "14.0" ]'));
});

test('all release platform builds compile through pnpm tauri build (never raw cargo build)', () => {
  for (const [name, expected] of [
    ['build-macos-aarch64', 'pnpm tauri build --no-bundle --target aarch64-apple-darwin'],
    ['build-macos-x86_64', 'pnpm tauri build --target x86_64-apple-darwin'],
    ['build-windows', 'pnpm tauri build --no-bundle --target x86_64-pc-windows-msvc'],
  ]) {
    const job = releaseJob(name);
    assert.ok(job.includes(expected), `${name} must compile via ${expected} so tauri/custom-protocol and src-tauri/.cargo/config.toml apply`);
    assert.ok(!job.includes('cargo build --manifest-path src-tauri/Cargo.toml'), `${name} must not bypass pnpm tauri build with raw cargo build`);
  }
});

test('CI runs the Parakeet sidecar build tests', () => {
  const workflow = ci.split(/(?=^  [\w-]+:)/m).find((part) => part.startsWith('  workflow:\n'));
  assert.ok(workflow, 'Missing CI job workflow');
  assert.match(workflow, /run: node --test scripts\/\*\.test\.cjs /);
  assert.ok(fs.existsSync(new URL('../../scripts/parakeet-sidecar-build.test.cjs', import.meta.url)));
});

test('Parakeet build script is target-aware and fail-closed', () => {
  for (const expected of [
    '--target)',
    'PARAKEET_TARGET_TRIPLE',
    'aarch64-apple-darwin',
    'x86_64-apple-darwin',
    'Unsupported macOS target triple',
    'SWIFT_TRIPLE="${SWIFT_ARCH}-apple-macosx14.0"',
    'arch -x86_64 /usr/bin/true',
    'Rosetta 2 is required',
    'actual_arch=$(lipo -archs "$OUTPUT_PATH" 2>/dev/null)',
    'ACTUAL_ARCH=$(lipo -archs "$OUTPUT_PATH" 2>/dev/null || true)',
    'payload.get("type") == "status"',
    '.type == "status"',
    "jq -s -e 'length == 1 and",
    'python3 or jq is required',
  ]) {
    assert.ok(buildSh.includes(expected), `build.sh misses ${expected}`);
  }
  assert.ok(!buildSh.includes('grep -Eq \'"type"'), 'no grep fallback for the status response');
  assert.equal((buildSh.match(/--triple "\$SWIFT_TRIPLE"/g) || []).length, 2, 'swift build and --show-bin-path both use --triple');
  assert.ok(buildSh.includes('STAMP_PATH="$OUTPUT_PATH.build"'));
  assert.ok(buildSh.includes('ln -sf "$(basename "$OUTPUT_PATH")" "$SYMLINK_PATH"'));
});

test('Rust build script propagates the Cargo target and panics when the sidecar is absent', () => {
  for (const expected of [
    'std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")',
    '#[cfg(target_os = "macos")]',
    '.arg("--target")',
    '.arg(&target_triple)',
  ]) {
    assert.ok(buildRs.includes(expected), `build.rs misses ${expected}`);
  }
  for (const pattern of [
    /let target_triple =\s*std::env::var\("TARGET"\)/,
    /build_script\s*\.is_file\(\)/,
    /binary_path\s*\.is_file\(\)/,
    /panic!\(\s*"Swift sidecar build script missing: \{\}"/,
    /panic!\(\s*"Expected Parakeet sidecar binary missing after successful build: \{\}"/,
  ]) {
    assert.match(buildRs, pattern);
  }
  assert.ok(!buildRs.includes('cargo:warning=Warning: Expected binary not found'));
  assert.ok(!buildRs.includes('cargo:warning=Swift build script not found'));
});

test('CPU baseline rejects non-thin-x86_64 Mach-O binaries before disassembly', () => {
  for (const expected of [
    'lipo -archs "$bin"',
    '[ "$archs" != "x86_64" ]',
    '::error::$bin is not a thin x86_64 Mach-O binary',
  ]) {
    assert.ok(cpuBaseline.includes(expected), `check-cpu-baseline.sh misses ${expected}`);
  }
  assert.ok(
    cpuBaseline.indexOf('macho_gate=true') < cpuBaseline.indexOf('llvm-objdump failed on $bin'),
    'the Mach-O gate must run before llvm-objdump',
  );
});

test('CPU baseline lipo gate rejects an arm64 Mach-O fixture on macOS', (t) => {
  if (process.platform !== 'darwin') return;
  if (spawnSync('clang', ['--version'], { stdio: 'ignore' }).status !== 0) return;

  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'cpu-baseline-macho-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const source = path.join(root, 'fixture.c');
  fs.writeFileSync(source, 'int main(void) { return 0; }\n');
  const arm = path.join(root, 'fixture-arm64');
  const x86 = path.join(root, 'fixture-x86_64');
  execFileSync('clang', ['-arch', 'arm64', '-mmacosx-version-min=14.0', source, '-o', arm]);
  execFileSync('clang', ['-arch', 'x86_64', '-mmacosx-version-min=14.0', source, '-o', x86]);
  const script = fileURLToPath(new URL('../../scripts/check-cpu-baseline.sh', import.meta.url));

  const rejected = spawnSync('bash', [script, arm], { encoding: 'utf8' });
  assert.notEqual(rejected.status, 0);
  assert.match(rejected.stdout + rejected.stderr, /not a thin x86_64 Mach-O binary/);

  const accepted = spawnSync('bash', [script, x86], { encoding: 'utf8' });
  assert.equal(accepted.status, 0, accepted.stdout + accepted.stderr);
});
