import assert from 'node:assert/strict';
import { appendFileSync, readFileSync, readdirSync } from 'node:fs';
import { release, version } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { sha256 } from './contracts.mjs';

const root = dirname(fileURLToPath(import.meta.url));

export function cacheKey(pin, inputs, platform) {
  return `local-polish-v1-${pin.commit}-${pin.archiveSha256}-${sha256(JSON.stringify({ inputs, platform }))}`;
}

export function buildIdentity() {
  const files = readdirSync(root, { withFileTypes: true })
    .filter((file) => file.isFile()).map((file) => file.name).sort();
  const inputs = files.map((file) => [file, sha256(readFileSync(join(root, file)))]);
  for (const file of ['.github/actions/local-polish/action.yml', '.github/workflows/native-ci.yml', '.github/workflows/release.yml']) {
    inputs.push([file, sha256(readFileSync(resolve(root, '../..', file)))]);
  }
  const pin = JSON.parse(readFileSync(join(root, 'source.json'), 'utf8'));
  if (process.env.GITHUB_ACTIONS) {
    for (const key of ['RUNNER_OS', 'RUNNER_ARCH']) {
      assert.ok(process.env[key], `Missing runner cache identity: ${key}`);
    }
  }
  return cacheKey(pin, inputs, {
    os: process.platform, arch: process.arch, runnerOS: process.env.RUNNER_OS,
    runnerArch: process.env.RUNNER_ARCH,
    image: process.env.ImageOS || `${process.platform}-${release()}`,
    imageVersion: process.env.ImageVersion || version(),
  });
}

export function verifyCachedBytes(bytes, info, identity, target) {
  assert.equal(info.identity, identity, 'Cached sidecar build inputs changed');
  assert.equal(info.target, target, 'Cached sidecar target changed');
  assert.equal(info.binarySha256, sha256(bytes), 'Cached sidecar SHA-256 mismatch');
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  assert.ok(process.env.GITHUB_OUTPUT, 'GITHUB_OUTPUT is required');
  appendFileSync(process.env.GITHUB_OUTPUT, `key=${buildIdentity()}\n`);
}
