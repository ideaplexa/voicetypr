import assert from 'node:assert/strict';
import { appendFileSync, readFileSync, readdirSync } from 'node:fs';
import { release, version } from 'node:os';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { sha256 } from './contracts.mjs';

const root = dirname(fileURLToPath(import.meta.url));

export function cacheKey(pin, inputs, platform) {
  return `local-polish-v2-${pin.commit}-${pin.archiveSha256}-${sha256(JSON.stringify({ inputs, platform }))}`;
}

const generatedDirectories = new Set(['.build', 'dist']);

export function buildInputs(rootDir = root) {
  const inputs = [];
  const walk = (directory, topLevel = false) => {
    const entries = readdirSync(directory, { withFileTypes: true })
      .sort((left, right) => (left.name < right.name ? -1 : left.name > right.name ? 1 : 0));
    for (const entry of entries) {
      const path = join(directory, entry.name);
      if (entry.isDirectory()) {
        if (!(topLevel && generatedDirectories.has(entry.name))) walk(path);
      } else if (entry.isFile()) {
        const name = relative(rootDir, path).split(sep).join('/');
        inputs.push([`sidecar/local-polish/${name}`, sha256(readFileSync(path))]);
      }
    }
  };
  walk(rootDir, true);
  return inputs;
}

export function buildIdentity({
  rootDir = root,
  repositoryRoot = resolve(root, '../..'),
  env = process.env,
  platform = {},
} = {}) {
  const inputs = buildInputs(rootDir);
  inputs.push(['.github/actions/local-polish/action.yml',
    sha256(readFileSync(resolve(repositoryRoot, '.github/actions/local-polish/action.yml')))]);
  const pin = JSON.parse(readFileSync(join(rootDir, 'source.json'), 'utf8'));
  if (env.GITHUB_ACTIONS) {
    for (const key of ['RUNNER_OS', 'RUNNER_ARCH']) {
      assert.ok(env[key], `Missing runner cache identity: ${key}`);
    }
  }
  return cacheKey(pin, inputs, {
    os: process.platform,
    arch: process.arch,
    runnerOS: env.RUNNER_OS ?? null,
    runnerArch: env.RUNNER_ARCH ?? null,
    image: env.ImageOS || `${process.platform}-${release()}`,
    imageVersion: env.ImageVersion || version(),
    ...platform,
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
