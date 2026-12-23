import assert from 'node:assert/strict';
import { copyFileSync, cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { archiveUrl, checkOverlay, checkPackaging, sha256, verifyArchive } from './contracts.mjs';
import { buildIdentity, buildInputs, cacheKey, verifyCachedBytes } from './cache.mjs';

const root = dirname(fileURLToPath(import.meta.url));
const read = (file) => readFileSync(resolve(root, '../..', file), 'utf8');
const config = (suffix) => JSON.parse(read(`src-tauri/tauri${suffix}.conf.json`));
const pin = JSON.parse(readFileSync(resolve(root, 'source.json'), 'utf8'));

test('checked-in overlays preserve all effective base bundle lists', () => {
  checkPackaging();
});

for (const platform of ['macos', 'windows']) {
  for (const field of ['externalBin', 'resources']) {
    test(`${platform} fails when its base adds ${field} not preserved in the overlay`, () => {
      const base = config('');
      const native = config(`.${platform}`);
      const owner = Object.hasOwn(native.bundle, field) ? native : base;
      owner.bundle[field].push('new-required-bundle-entry');
      assert.throws(() => checkOverlay(base, native, config(`.${platform}.local-polish`)), /overlay drops/);
    });
  }
}

test('platform arrays replace root arrays, and missing platform arrays inherit them', () => {
  const base = { bundle: { resources: ['base'], externalBin: ['base-bin'] } };
  const overlay = { bundle: {
    resources: ['platform', '../sidecar/local-polish/NOTICE'],
    externalBin: ['base-bin', '../sidecar/local-polish/dist/local-polish-sidecar'],
  } };
  checkOverlay(base, { bundle: { resources: ['platform'] } }, overlay);
  assert.throws(() => checkOverlay(base, {}, overlay), /overlay drops resources/);
  assert.throws(() => checkOverlay(base, { bundle: { resources: { base: 'destination' } } }, overlay), /must be lists/);
});

test('archive URL uses the full commit, not mutable tag; only pinned bytes pass', () => {
  assert.equal(archiveUrl(pin), `https://codeload.github.com/ggml-org/llama.cpp/tar.gz/${pin.commit}`);
  const bytes = Buffer.from('archive fixture');
  const fixture = { ...pin, archiveSha256: sha256(bytes) };
  verifyArchive(bytes, fixture);
  assert.throws(() => verifyArchive(Buffer.from('corrupt archive'), fixture), /SHA-256 mismatch/);
  assert.throws(() => archiveUrl({ ...pin, commit: 'b12359' }));
  assert.throws(() => archiveUrl({ ...pin, archiveSha256: undefined }));
});

test('cache identity changes with either pin, build inputs, or runner platform/image', () => {
  const inputs = [['build.mjs', 'build-hash'], ['parent-watch.cpp', 'watch-hash']];
  const platform = { os: 'darwin', arch: 'arm64', runnerOS: 'macOS', runnerArch: 'ARM64', image: 'macos-15', imageVersion: '1' };
  const key = cacheKey(pin, inputs, platform);
  assert.equal(key, cacheKey(pin, inputs, platform));
  for (const changed of [{ ...pin, commit: 'a'.repeat(40) }, { ...pin, archiveSha256: 'b'.repeat(64) }]) {
    assert.notEqual(key, cacheKey(changed, inputs, platform));
  }
  assert.notEqual(key, cacheKey(pin, [...inputs, ['options.cmake', 'changed']], platform));
  assert.notEqual(key, cacheKey(pin, [inputs[0], ['parent-watch.cpp', 'changed']], platform));
  for (const field of Object.keys(platform)) {
    assert.notEqual(key, cacheKey(pin, inputs, { ...platform, [field]: 'changed' }));
  }
});

function localPolishIdentityFixture() {
  const repositoryRoot = mkdtempSync(join(tmpdir(), 'local-polish-identity-'));
  const rootDir = join(repositoryRoot, 'local-polish');
  const generated = new Set(['.build', 'dist']);
  cpSync(root, rootDir, {
    recursive: true,
    filter: (source) => {
      const first = relative(root, source).split(sep)[0];
      return first === '' || !generated.has(first);
    },
  });
  const actionDirectory = join(repositoryRoot, '.github/actions/local-polish');
  mkdirSync(actionDirectory, { recursive: true });
  copyFileSync(resolve(root, '../../.github/actions/local-polish/action.yml'), join(actionDirectory, 'action.yml'));
  mkdirSync(join(repositoryRoot, '.github/workflows'), { recursive: true });
  for (const workflow of ['native-ci.yml', 'release.yml']) {
    writeFileSync(join(repositoryRoot, '.github/workflows', workflow), 'original workflow bytes\n');
  }
  return { repositoryRoot, rootDir };
}

const identityPlatform = {
  os: 'darwin', arch: 'arm64', runnerOS: 'macOS', runnerArch: 'ARM64', image: 'macos-15', imageVersion: '1',
};
const fixtureIdentity = (fixture, platform = identityPlatform) => buildIdentity({
  rootDir: fixture.rootDir,
  repositoryRoot: fixture.repositoryRoot,
  env: {},
  platform,
});

test('build identity ignores workflow edits but tracks source, build, action and platform inputs', () => {
  const unchanged = localPolishIdentityFixture();
  try {
    const key = fixtureIdentity(unchanged);
    assert.match(key, /^local-polish-v2-/);
    assert.ok(buildInputs(unchanged.rootDir).every(([name]) => name.startsWith('sidecar/local-polish/')));
    for (const workflow of ['native-ci.yml', 'release.yml']) {
      writeFileSync(join(unchanged.repositoryRoot, '.github/workflows', workflow), 'unrelated workflow edit\n');
    }
    assert.equal(fixtureIdentity(unchanged), key);
  } finally {
    rmSync(unchanged.repositoryRoot, { recursive: true, force: true });
  }

  const mutations = [
    ['source.json', (fixture) => writeFileSync(join(fixture.rootDir, 'source.json'), JSON.stringify({ ...pin, archiveSha256: 'c'.repeat(64) }))],
    ['build.mjs', (fixture) => writeFileSync(join(fixture.rootDir, 'build.mjs'), `${readFileSync(join(fixture.rootDir, 'build.mjs'), 'utf8')}\n// build input changed\n`)],
    ['action.yml', (fixture) => writeFileSync(join(fixture.repositoryRoot, '.github/actions/local-polish/action.yml'), 'changed action\n')],
  ];
  for (const [name, mutate] of mutations) {
    const fixture = localPolishIdentityFixture();
    try {
      const key = fixtureIdentity(fixture);
      mutate(fixture);
      assert.notEqual(fixtureIdentity(fixture), key, `${name} must invalidate the cache`);
    } finally {
      rmSync(fixture.repositoryRoot, { recursive: true, force: true });
    }
  }

  for (const field of Object.keys(identityPlatform)) {
    const fixture = localPolishIdentityFixture();
    try {
      assert.notEqual(
        fixtureIdentity(fixture, { ...identityPlatform, [field]: 'changed' }),
        fixtureIdentity(fixture),
        `${field} must invalidate the cache`,
      );
    } finally {
      rmSync(fixture.repositoryRoot, { recursive: true, force: true });
    }
  }
});

test('cached bytes fail closed for corruption, foreign inputs, or foreign target', () => {
  const bytes = Buffer.from('binary fixture');
  const info = { identity: 'inputs', target: 'native', binarySha256: sha256(bytes) };
  verifyCachedBytes(bytes, info, 'inputs', 'native');
  assert.throws(() => verifyCachedBytes(Buffer.from('corrupt'), info, 'inputs', 'native'), /SHA-256 mismatch/);
  assert.throws(() => verifyCachedBytes(bytes, info, 'other-inputs', 'native'), /build inputs changed/);
  assert.throws(() => verifyCachedBytes(bytes, info, 'inputs', 'other-target'), /target changed/);
});

test('native CI uses exact caches and revalidates; releases never consume CI helper caches', () => {
  const action = read('.github/actions/local-polish/action.yml');
  assert.match(action, /uses: actions\/cache\/restore@/);
  assert.match(action, /uses: actions\/cache\/save@/);
  assert.doesNotMatch(action, /restore-keys|lookup-only/);
  assert.equal((action.match(/key: \$\{\{ steps.identity.outputs.key \}\}/g) ?? []).length, 2);
  assert.match(action, /if: steps.cache.outputs.cache-hit == 'true'[\s\S]*?run: node sidecar\/local-polish\/build.mjs --cached/);
  assert.match(action, /if: steps.cache.outputs.cache-hit != 'true'[\s\S]*?run: node sidecar\/local-polish\/build.mjs\n/);
  const native = read('.github/workflows/native-ci.yml');
  assert.equal((native.match(/uses: \.\/\.github\/actions\/local-polish/g) ?? []).length, 2);
  const release = read('.github/workflows/release.yml');
  assert.doesNotMatch(release, /uses: \.\/\.github\/actions\/local-polish|build.mjs --cached|path: sidecar\/local-polish\/dist/);
  assert.equal((release.match(/run: node sidecar\/local-polish\/build.mjs\n/g) ?? []).length, 2);
  const cache = read('sidecar/local-polish/cache.mjs');
  assert.doesNotMatch(cache, /\.github\/workflows\/(native-ci|release)\.yml/);
  const build = read('sidecar/local-polish/build.mjs');
  assert.ok(build.indexOf('verifyArchive(archive, pin)') < build.indexOf("run('tar'"));
  assert.match(build, /verifyCachedBytes\([\s\S]*?verify\(binary\)/);
});

test('Store build remains outside the Local Polish packaging lane', () => {
  for (const file of ['src-tauri/tauri.windows.store.conf.json', '.github/workflows/store-msix.yml', 'scripts/build-msix-store.ps1']) {
    assert.doesNotMatch(read(file), /local-polish/);
  }
});
