import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { classifyChangedFiles, isReleaseFrontendPath } from './classify-ci-changes.mjs';
import { isReleaseFrontendDiff, verifyReleaseCi } from './release-ci-gate.mjs';

const repository = 'ideaplexa/voicetypr';
const frontend = ['changes', 'workflow', 'frontend'];
const full = [...frontend, 'native / build-macos', 'native / build-windows'];
const success = { status: 'completed', conclusion: 'success' };
const header = `:100644 100644 ${'a'.repeat(40)} ${'b'.repeat(40)} M\0`;
const record = (path) => `${header}${path}\0`;

test('release path allowlist covers UI, copy, images and docs and agrees with CI', () => {
  for (const path of [
    'src/App.tsx', 'src/lib/i18n.ts', 'src/components/__tests__/widget.test.tsx',
    'src/pill.css', 'src/assets/icons/logo.svg', 'src/locales/el.json', 'public/AppIcon.png',
    'public/favicon.ico', 'public/hero.webp', 'docs/article.md', 'docs/screenshots/a.jpg',
    'docs/example.jpeg', 'docs/animation.gif', 'README.md', 'CHANGELOG.md',
  ]) {
    assert.ok(isReleaseFrontendPath(path), path);
    assert.ok(isReleaseFrontendDiff(record(path)), path);
    const result = classifyChangedFiles([path], { releasePush: true });
    assert.equal(result.nativeRequired, false, path);
    assert.equal(result.frontendRequired, true, path);
  }
  assert.equal(classifyChangedFiles(['README.md']).frontendRequired, false);
  assert.equal(classifyChangedFiles(['docs/article.md', '.github/workflows/ci.yml'], { releasePush: true }).frontendRequired, false);
});

test('only eligible branch pushes start the frontend for documentation alone', (t) => {
  const cwd = mkdtempSync(join(tmpdir(), 'ci-classifier-'));
  t.after(() => rmSync(cwd, { force: true, recursive: true }));
  const classifier = fileURLToPath(new URL('./classify-ci-changes.mjs', import.meta.url));
  for (const [event, ref, expected] of [
    ['push', 'refs/heads/main', true], ['push', 'refs/heads/hotfix/fix', true],
    ['push', 'refs/heads/release/test', false], ['pull_request', 'refs/pull/42/merge', false],
  ]) {
    const output = join(cwd, 'outputs');
    writeFileSync(output, '');
    execFileSync(process.execPath, [classifier, '--null'], {
      cwd, input: 'README.md\0docs/notes.md\0CHANGELOG.md\0',
      env: { ...process.env, GITHUB_EVENT_NAME: event, GITHUB_REF: ref, GITHUB_OUTPUT: output },
    });
    const lines = readFileSync(output, 'utf8').trim().split('\n');
    assert.ok(lines.includes(`frontend_required=${expected}`));
    assert.ok(lines.includes('native_required=false'));
  }
});

test('one unknown, embedded, native, build, dependency or ambiguous path disqualifies the entire diff', () => {
  for (const path of [
    'src-tauri/src/lib.rs', 'src-tauri/README.md', 'sidecar/parakeet-swift/Package.swift',
    'tools/worker.rs', 'transcript-text/src/lib.rs', 'vulkan-device-select/Cargo.toml',
    'package.json', 'pnpm-workspace.yaml', 'pnpm-lock.yaml', 'package-lock.json', 'yarn.lock',
    'vite.config.ts', 'vite.config.mjs', 'vitest.config.ts', 'tsconfig.json', 'tsconfig.node.json',
    'index.html', 'pill.html', 'toast.html', '.github/workflows/ci.yml', '.github/scripts/file.mjs',
    'scripts/README.md', 'scripts/build.sh', 'Cargo.toml', 'Cargo.lock', '.cargo/config.toml',
    'tauri.conf.json', 'rust-toolchain.toml', 'build.rs', 'apps/site/src/index.ts', 'plans/note.md',
    'unknown', 'OTHER.md', 'src/tool.rs', 'src/vite.config.ts', 'src/locales/package.json',
    'src/tsconfig.app.ts', 'public/.github/x.svg', 'docs/setup.sh', 'docs/package.json',
    'src/components/AppShell.tsx', 'src/components/Sidebar.tsx', 'src/components/sections/models/cloudDelivery.json',
    'src/../other.ts', './src/App.tsx', '/src/App.tsx', 'src//App.tsx', 'src/./App.tsx',
    'src\\App.tsx', 'src/menu\nitem.tsx', 'src/invalid\ufffd.ts', 'src/', '', 'Src/App.tsx',
  ]) {
    assert.equal(isReleaseFrontendPath(path), false, path);
    assert.equal(isReleaseFrontendDiff(record('src/App.tsx') + record(path)), false, path);
  }
  for (const path of ['src/components/Sidebar.tsx', 'src/components/sections/models/cloudDelivery.json']) {
    assert.equal(classifyChangedFiles([path]).nativeRequired, true, path);
  }
});

test('malformed output, mode changes, links, submodules, deletes and renames fail closed', () => {
  const valid = record('src/App.tsx');
  for (const raw of [
    '', '\0', header, valid.slice(0, -1), valid + 'extra\0', valid.replace(' M', ' A'),
    valid.replace(' M', ' D'), valid.replace(' M', ' T'), valid.replace(' M', ' R100') + 'src/New.tsx\0',
    ...['100755', '120000', '160000'].map((mode) => valid.replaceAll('100644', mode)),
  ]) assert.equal(isReleaseFrontendDiff(raw), false, JSON.stringify(raw));
});

// Exercise the actual first-parent walk and raw Git diff. Only GitHub's read API is simulated.
function fixture(t) {
  const cwd = mkdtempSync(join(tmpdir(), 'release-ci-'));
  t.after(() => rmSync(cwd, { force: true, recursive: true }));
  const git = (...args) => execFileSync('git', ['-c', 'user.name=CI', '-c', 'user.email=ci@example.org',
    '-c', 'commit.gpgsign=false', ...args], { cwd, encoding: 'utf8' }).trim();
  git('init', '-q', '-b', 'main');
  function commit(files = {}) {
    for (const [file, contents] of Object.entries(files)) {
      mkdirSync(dirname(join(cwd, file)), { recursive: true });
      writeFileSync(join(cwd, file), contents);
    }
    git('add', '-A');
    git('commit', '-qm', 'fixture', '--allow-empty');
    return git('rev-parse', 'HEAD');
  }
  const base = commit({ 'src/App.tsx': 'initial', 'README.md': 'initial' });
  const sha = commit({ 'src/App.tsx': 'updated', 'public/logo.png': 'image' });
  const runs = [];
  function add(head, names, overrides = {}) {
    const run = {
      ...success, event: 'push', path: '.github/workflows/ci.yml', head_repository: { full_name: repository },
      head_sha: head, head_branch: 'main', id: runs.length + 1,
      jobs: names.map((name) => ({ ...success, name })), ...overrides,
    };
    runs.push(run);
    return run;
  }
  function read(endpoint) {
    if (endpoint.startsWith('actions/workflows/ci.yml/runs?')) {
      const query = new URLSearchParams(endpoint.split('?')[1]);
      assert.equal(query.get('status'), 'success');
      const matches = runs.filter((run) => query.has('event')
        ? run.event === query.get('event') : run.head_sha === query.get('head_sha'));
      return [{ workflow_runs: [] }, { workflow_runs: matches }];
    }
    if (endpoint.startsWith('git/commits/')) {
      const id = endpoint.split('/').pop();
      return [{ sha: id, tree: { sha: git('rev-parse', `${id}^{tree}`) } }];
    }
    const match = /^actions\/runs\/(\d+)\/jobs\?per_page=100$/.exec(endpoint);
    assert.ok(match, endpoint);
    const jobs = runs[Number(match[1]) - 1].jobs;
    return [{ jobs: jobs.slice(0, 2) }, { jobs: jobs.slice(2) }];
  }
  const verify = (options = {}) => verifyReleaseCi({ cwd, repository, sha, ref: 'refs/heads/main', read, ...options });
  return { cwd, git, commit, base, sha, runs, add, verify, read };
}

test('direct passes win in order, even on beta branches, and matching trees are independently checked', (t) => {
  const { sha, git, commit, add, verify } = fixture(t);
  const next = commit();
  const options = { sha: next, ref: 'refs/heads/release/beta' };
  const tree = git('rev-parse', 'HEAD^{tree}');
  const candidate = add(sha, full, { head_commit: { tree_id: tree }, event: 'workflow_dispatch' });
  assert.deepEqual(verify(options), { kind: 'tree', run: candidate.id, tree });
  candidate.head_sha = git('rev-parse', 'HEAD~2');
  assert.throws(() => verify(options), /Missing full CI/);
  candidate.head_sha = sha;
  candidate.jobs.pop();
  assert.throws(() => verify(options), /Missing full CI/);
  candidate.jobs.push({ ...success, name: full.at(-1) });
  const exact = add(next, full, { event: 'schedule' });
  assert.deepEqual(verify(options), { kind: 'exact', run: exact.id });
});

test('exact frontend plus nearest full first-parent on the same release branch passes', (t) => {
  const { base, sha, commit, add, verify } = fixture(t);
  const next = commit({ 'CHANGELOG.md': 'notes' });
  const current = add(next, frontend);
  add(sha, frontend);
  const ancestor = add(base, full, { event: 'schedule' });
  const expected = { kind: 'frontend', run: current.id, base, fullRun: ancestor.id };
  assert.deepEqual(verify({ sha: next }), expected);
  current.head_branch = ancestor.head_branch = 'hotfix/x';
  assert.throws(() => verify({ sha: next }), /Missing full CI/);
  assert.deepEqual(verify({ sha: next, ref: 'refs/heads/hotfix/x' }), expected);
  for (const ref of ['refs/heads/release/x', 'refs/tags/main', 'refs/heads/hotfix/', 'refs/heads/topic']) {
    current.head_branch = ancestor.head_branch = ref.split('/').slice(2).join('/');
    assert.throws(() => verify({ sha: next, ref }), /Missing full CI/);
  }
});

test('both runs need complete, successful, same-repo non-PR evidence on the right branch and SHA', (t) => {
  const { base, sha, add, verify, runs } = fixture(t);
  for (const index of [0, 1]) {
    for (const patch of [
      { status: 'in_progress' }, { conclusion: 'cancelled' }, { conclusion: 'failure' },
      { event: 'pull_request' }, { event: 'pull_request_target' }, { event: undefined },
      { head_repository: { full_name: 'someone/fork' } }, { path: '.github/workflows/windows-check.yml' },
      { head_branch: 'other' }, { head_sha: 'f'.repeat(40) },
    ]) {
      runs.length = 0;
      add(sha, frontend);
      add(base, full);
      Object.assign(runs[index], patch);
      assert.throws(() => verify(), /Missing full CI/);
    }
    for (const name of index === 0 ? frontend : full) {
      runs.length = 0;
      add(sha, frontend);
      add(base, full);
      const job = runs[index].jobs.find((item) => item.name === name);
      job.conclusion = 'skipped';
      add(runs[index].head_sha, [name]); // No combining partial runs.
      assert.throws(() => verify(), /Missing full CI/);
      job.conclusion = 'success';
      job.status = 'in_progress';
      assert.throws(() => verify(), /Missing full CI/);
    }
  }
});

test('a native change before the final frontend commit blocks reuse', (t) => {
  const { sha, commit, add, verify } = fixture(t);
  commit({ 'src-tauri/src/lib.rs': 'native' });
  const next = commit({ 'src/App.tsx': 'new UI' });
  add(sha, full);
  add(next, frontend);
  assert.throws(() => verify({ sha: next }), /outside the frontend allowlist/);
});

test('real deletes, renames and symlinks are rejected even under frontend roots', (t) => {
  const { cwd, git, sha, commit, add, verify } = fixture(t);
  add(sha, full);
  for (const change of [
    () => rmSync(join(cwd, 'src/App.tsx')),
    () => renameSync(join(cwd, 'src/App.tsx'), join(cwd, 'src/New.tsx')),
    () => symlinkSync('../README.md', join(cwd, 'src/Link.tsx')),
  ]) {
    git('checkout', '-q', '--detach', sha);
    change();
    const next = commit();
    add(next, frontend);
    assert.throws(() => verify({ sha: next }), /outside the frontend allowlist/);
  }
});

test('a merge second parent cannot supply the ancestor pass', (t) => {
  const { base, git, commit, add, verify } = fixture(t);
  git('checkout', '-qb', 'side', base);
  const side = commit({ 'src/Other.tsx': 'other' });
  git('checkout', '-q', 'main');
  git('merge', '--no-ff', '-qm', 'merge', 'side');
  const sha = git('rev-parse', 'HEAD');
  add(sha, frontend);
  add(side, full);
  assert.throws(() => verify({ sha }), /Missing full CI/);
});

test('the first-parent search stops at 25 and includes the boundary', (t) => {
  const { base, sha, git, add, verify } = fixture(t);
  let head = sha;
  for (let i = 0; i < 24; i++) head = git('commit-tree', 'HEAD^{tree}', '-p', head, '-m', 'empty');
  git('checkout', '-q', '--detach', head);
  add(head, frontend);
  add(base, full);
  assert.equal(verify({ sha: head }).base, base);
  head = git('commit-tree', 'HEAD^{tree}', '-p', head, '-m', 'empty');
  git('checkout', '-q', '--detach', head);
  add(head, frontend);
  assert.throws(() => verify({ sha: head }), /Missing full CI/);
});

test('shallow, wrong checkout, absent history and API errors do not grant the fast path', (t) => {
  const { cwd, base, sha, add, verify } = fixture(t);
  add(sha, frontend);
  assert.throws(() => verify(), /Missing full CI/);
  add(base, full);
  assert.throws(() => verify({ sha: base }), /exact dispatched commit/);
  assert.throws(() => verify({ read: () => { throw new Error('API error'); } }), /API error/);
  writeFileSync(join(cwd, '.git/shallow'), `${base}\n`);
  assert.throws(() => verify(), /Missing full CI/);
});
