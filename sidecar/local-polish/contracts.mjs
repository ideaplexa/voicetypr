import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = dirname(fileURLToPath(import.meta.url));
export const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

export function archiveUrl(pin) {
  assert.equal(pin.repository, 'https://github.com/ggml-org/llama.cpp.git');
  assert.match(pin.commit, /^[a-f0-9]{40}$/);
  assert.match(pin.archiveSha256, /^[a-f0-9]{64}$/);
  return `https://codeload.github.com/ggml-org/llama.cpp/tar.gz/${pin.commit}`;
}

export function verifyArchive(bytes, pin) {
  archiveUrl(pin);
  assert.equal(sha256(bytes), pin.archiveSha256, 'Local Polish source archive SHA-256 mismatch');
}

export function checkOverlay(base, platform, overlay) {
  for (const field of ['externalBin', 'resources']) {
    const effective = Object.hasOwn(platform.bundle ?? {}, field)
      ? platform.bundle[field] : base.bundle?.[field] ?? [];
    const replacement = overlay.bundle?.[field];
    assert.ok(Array.isArray(effective) && Array.isArray(replacement), `${field} must be lists`);
    for (const entry of effective) {
      assert.equal(typeof entry, 'string');
      assert.ok(replacement.includes(entry), `Local Polish overlay drops ${field} entry: ${entry}`);
    }
  }
  assert.ok(overlay.bundle.externalBin.includes('../sidecar/local-polish/dist/local-polish-sidecar'));
  assert.ok(overlay.bundle.resources.includes('../sidecar/local-polish/NOTICE'));
}

export function checkPackaging(repo = resolve(root, '../..')) {
  const config = (suffix) => JSON.parse(readFileSync(join(repo, 'src-tauri', `tauri${suffix}.conf.json`), 'utf8'));
  for (const platform of ['macos', 'windows']) {
    checkOverlay(config(''), config(`.${platform}`), config(`.${platform}.local-polish`));
  }
  const arm64 = config('.macos.local-polish').bundle;
  assert.ok(arm64.externalBin.includes('../tools/cohere-speech-runtime/dist/cohere-worker'), 'arm64 overlay drops cohere-worker');
  assert.ok(arm64.resources.includes('../tools/cohere-speech-runtime/NOTICE'), 'arm64 overlay drops the cohere-worker NOTICE');
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  checkPackaging();
  console.log('Both Local Polish overlays preserve effective base bundle lists.');
}
