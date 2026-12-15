import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const read = (file) => readFileSync(new URL(file, import.meta.url), 'utf8').replaceAll('\r\n', '\n');
const native = read('../workflows/native-ci.yml');
const release = read('../workflows/release.yml');

function job(name) {
  const block = native.split(/(?=^  [\w-]+:)/m).find((part) => part.startsWith(`  ${name}:\n`));
  assert.ok(block, `Missing native job ${name}`);
  return block;
}

test('release gates depend on every independent native lane and propagate its result', () => {
  for (const [platform, runner, lanes] of [
    ['macos', 'macos-26', ['macos-checks', 'macos-bundle']],
    ['windows', 'windows-2022', ['windows-checks', 'windows-bundle', 'windows-haswell-sde']],
  ]) {
    const gate = job(`build-${platform}`);
    assert.ok(release.includes(`"native / build-${platform}"`));
    assert.ok(gate.includes(`needs: [${lanes.join(', ')}]`));
    assert.match(gate, /runs-on: ubuntu-latest/);
    assert.doesNotMatch(gate, /^    (name|if):|continue-on-error:/m);
    for (const lane of lanes) {
      const child = job(lane);
      assert.ok(child.includes(`runs-on: ${runner}`));
      assert.doesNotMatch(child, /^    (needs|if|name):|continue-on-error:/m);
    }
  }
  assert.match(job('return-probe-rows'), /needs: build-windows[\s\S]*name: ci-windows-x64-preview/);
  assert.match(job('windows-bundle'), /name: ci-windows-x64-preview[\s\S]*name: ci-windows-x64-nsis/);
  assert.match(job('macos-bundle'), /name: ci-macos-aarch64-preview/);
});

test('both Vulkan consumers use the checked binary and retain compiler evidence on a cache hit', () => {
  const action = read('../actions/whisper-vulkan/action.yml');
  const binary = 'sidecar/whisper-vulkan/dist/whisper-vulkan-sidecar-x86_64-pc-windows-msvc.exe';
  for (const lane of ['windows-bundle', 'windows-haswell-sde']) {
    assert.ok(job(lane).includes('uses: ./.github/actions/whisper-vulkan'));
    assert.ok(job(lane).includes(binary));
  }
  assert.ok(!release.includes('uses: ./.github/actions/whisper-vulkan'));
  assert.match(job('windows-haswell-sde'), /require-runtime: 'true'/);
  assert.doesNotMatch(action, /restore-keys:/);
  const cache = action.split('uses: actions/cache@v5')[1].split('    - name:')[0];
  for (const input of ['sidecar/whisper-vulkan/**', 'transcript-text/**', 'vulkan-device-select/**',
    'env.VULKAN_RUNTIME_VERSION', 'steps.baseline.outputs.hash', binary,
    'sidecar.sha256', 'CMakeCache.txt', 'ggml-cpu.vcxproj', 'whisper.vcxproj']) {
    assert.ok(cache.includes(input), input);
  }
  assert.match(action, /Build Whisper Vulkan sidecar\n      if: steps.sidecar.outputs.cache-hit != 'true'/);
  assert.match(job('windows-bundle'), /check-whisper-release-flags.sh D:\/b\/app\/release\/build D:\/b\/vulkan\/release\/build/);
});
