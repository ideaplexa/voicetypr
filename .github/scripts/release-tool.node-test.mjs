import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';

import {
  applyReleaseVersion,
  assertRemoteTagAvailable,
  calculateReleaseVersion,
  extractBetaCommitHighlights,
  extractChangelogHighlights,
  releaseTagRef,
  resolveUpdaterNotes,
} from './release-tool.mjs';

it('generates release notes against the dispatched base commit before the tag exists', () => {
  const workflow = fs.readFileSync(new URL('../workflows/release.yml', import.meta.url), 'utf8');
  assert.match(workflow, /base_sha: \$\{\{ steps\.base\.outputs\.sha \}\}/);
  const gate = workflow.split('  ci-gate:\n')[1]?.split('\n  prepare:\n')[0];
  assert.ok(gate);
  assert.match(gate, /ref: \$\{\{ github\.sha \}\}\n\s+fetch-depth: 0\n\s+persist-credentials: false/);
  assert.match(gate, /node \.github\/scripts\/release-ci-gate\.mjs\n\s+echo "sha=\$GITHUB_SHA" >> "\$GITHUB_OUTPUT"/);
  assert.doesNotMatch(gate, /continue-on-error|if:|: write/);
  assert.match(workflow, /prepare:\n    needs: ci-gate/);
  assert.match(workflow, /echo "sha=\$\{\{ needs\.ci-gate\.outputs\.sha \}\}" >> "\$GITHUB_OUTPUT"/);
  const prepareBody = workflow.split('      - name: Prepare release body\n')[1]?.split('\n      - name:')[0];
  assert.ok(prepareBody);
  assert.match(prepareBody, /RELEASE_BASE_SHA: \$\{\{ needs\.prepare\.outputs\.base_sha \}\}/);
  assert.match(prepareBody, /-f target_commitish="\$RELEASE_BASE_SHA"/);
});

describe('release version calculation', () => {
  it('calculates stable release types from a stable version', () => {
    assert.deepEqual(
      calculateReleaseVersion({ current: '2.0.5', channel: 'stable', releaseType: 'current' }),
      { version: '2.0.5', tag: 'v2.0.5' },
    );
    assert.equal(
      calculateReleaseVersion({ current: '2.0.5', channel: 'stable', releaseType: 'patch' }).version,
      '2.0.6',
    );
    assert.equal(
      calculateReleaseVersion({ current: '2.0.5', channel: 'stable', releaseType: 'minor' }).version,
      '2.1.0',
    );
    assert.equal(
      calculateReleaseVersion({ current: '2.0.5', channel: 'stable', releaseType: 'major' }).version,
      '3.0.0',
    );
  });

  it('promotes the current prerelease base to stable', () => {
    assert.deepEqual(
      calculateReleaseVersion({
        current: '2.1.0-beta.7',
        channel: 'stable',
        releaseType: 'current',
      }),
      { version: '2.1.0', tag: 'v2.1.0' },
    );
  });

  it('creates beta versions only from a positive sequence number', () => {
    assert.deepEqual(
      calculateReleaseVersion({
        current: '2.0.5',
        channel: 'beta',
        releaseType: 'patch',
        betaNumber: '8',
      }),
      { version: '2.0.6-beta.8', tag: 'v2.0.6-beta.8' },
    );

    for (const betaNumber of ['', '0', '-1', '01', 'x']) {
      assert.throws(
        () =>
          calculateReleaseVersion({
            current: '2.0.5',
            channel: 'beta',
            releaseType: 'patch',
            betaNumber,
          }),
        /positive integer/,
      );
    }
    assert.throws(
      () =>
        calculateReleaseVersion({
          current: '2.0.5',
          channel: 'beta',
          releaseType: 'current',
          betaNumber: '1',
        }),
      /newer major, minor, or patch/,
    );
  });
});

describe('exact release tag lookup', () => {
  it('constructs one exact full tag ref', () => {
    assert.equal(releaseTagRef('v2.0.5'), 'refs/tags/v2.0.5');
    assert.throws(() => releaseTagRef('v2.0.5*'), /Invalid release tag/);
  });

  it('does not mistake a similarly prefixed beta tag for a stable tag', () => {
    const repository = fs.mkdtempSync(path.join(os.tmpdir(), 'voicetypr-release-tags-'));
    try {
      execFileSync('git', ['init', '--quiet'], { cwd: repository });
      execFileSync('git', ['config', 'user.name', 'Release Test'], { cwd: repository });
      execFileSync('git', ['config', 'user.email', 'release-test@example.invalid'], {
        cwd: repository,
      });
      fs.writeFileSync(path.join(repository, 'fixture.txt'), 'fixture\n');
      execFileSync('git', ['add', 'fixture.txt'], { cwd: repository });
      execFileSync('git', ['commit', '--quiet', '-m', 'fixture'], { cwd: repository });
      execFileSync('git', ['tag', 'v2.0.5-beta.7'], { cwd: repository });

      assert.doesNotThrow(() =>
        assertRemoteTagAvailable('v2.0.5', { cwd: repository, remote: repository }),
      );

      execFileSync('git', ['tag', 'v2.0.5'], { cwd: repository });
      assert.throws(
        () => assertRemoteTagAvailable('v2.0.5', { cwd: repository, remote: repository }),
        /already exists/,
      );
    } finally {
      fs.rmSync(repository, { recursive: true, force: true });
    }
  });
});

describe('release version files', () => {
  it('updates package.json and the Cargo package version together', () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'voicetypr-release-version-'));
    try {
      fs.mkdirSync(path.join(root, 'src-tauri'));
      fs.writeFileSync(path.join(root, 'package.json'), '{"name":"voicetypr","version":"2.0.5"}\n');
      fs.writeFileSync(
        path.join(root, 'src-tauri', 'Cargo.toml'),
        '[package]\nname = "voicetypr"\nversion = "2.0.5"\n',
      );

      applyReleaseVersion(root, '2.0.6-beta.1');

      assert.equal(JSON.parse(fs.readFileSync(path.join(root, 'package.json'))).version, '2.0.6-beta.1');
      assert.match(
        fs.readFileSync(path.join(root, 'src-tauri', 'Cargo.toml'), 'utf8'),
        /^version = "2\.0\.6-beta\.1"$/m,
      );
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
});

describe('updater highlights generation', () => {
  it('wires optional notes input into release.yml without raw shell interpolation', () => {
    const workflow = fs.readFileSync(new URL('../workflows/release.yml', import.meta.url), 'utf8');
    assert.match(workflow, /^\s+notes:\n\s+description:/m);
    const step = workflow.split('      - name: Generate latest.json\n')[1]?.split('\n      # Full release copy')[0];
    assert.ok(step);
    assert.match(step, /RELEASE_NOTES_INPUT: \$\{\{ inputs\.notes \}\}/);
    assert.match(step, /node \.github\/scripts\/release-tool\.mjs generate-notes/);
    assert.doesNotMatch(step, /--arg notes "\$\{\{ inputs\.notes \}\}"/);
  });

  it('prefers explicit dispatch notes and rejects oversized payloads', () => {
    assert.equal(
      resolveUpdaterNotes({
        channel: 'beta',
        version: '2.2.0-beta.12',
        tag: 'v2.2.0-beta.12',
        explicitNotes: '  - First highlight\r\n- Second highlight  \n',
      }),
      '- First highlight\n- Second highlight',
    );
    assert.throws(
      () =>
        resolveUpdaterNotes({
          channel: 'stable',
          version: '2.2.0',
          tag: 'v2.2.0',
          explicitNotes: 'x'.repeat(33 * 1024),
        }),
      /exceed/,
    );
  });

  it('extracts up to five plain highlights from CHANGELOG.md for stable releases', () => {
    const changelog = `## 2.2.0 (unreleased)

* **Tap or hold shortcut mode.** Tap once or hold while speaking.
* **Lower idle CPU.** Fixes background polling overhead.
* Plain bullet without bold title.
* **Smaller changes.**
  * Nested item should be skipped.
* **Fourth item.** Details here.
* **Fifth item.** Details here.
* **Sixth item.** Should be truncated.

## 2.1.0

* **Old item.** Ignored.
`;
    assert.deepEqual(extractChangelogHighlights(changelog, '2.2.0'), [
      '- Tap or hold shortcut mode.',
      '- Lower idle CPU.',
      '- Plain bullet without bold title.',
      '- Fourth item.',
      '- Fifth item.',
    ]);

    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'voicetypr-changelog-notes-'));
    try {
      fs.writeFileSync(path.join(root, 'CHANGELOG.md'), changelog);
      assert.equal(
        resolveUpdaterNotes({ channel: 'stable', version: '2.2.0', tag: 'v2.2.0', root }),
        '- Tap or hold shortcut mode.\n- Lower idle CPU.\n- Plain bullet without bold title.\n- Fourth item.\n- Fifth item.',
      );
      assert.equal(
        resolveUpdaterNotes({ channel: 'stable', version: '9.9.9', tag: 'v9.9.9', root }),
        'See the release notes for v9.9.9',
      );
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it('extracts cleaned user-facing commits since the numerically latest beta tag', () => {
    const repo = fs.mkdtempSync(path.join(os.tmpdir(), 'voicetypr-beta-notes-'));
    try {
      execFileSync('git', ['init', '--quiet'], { cwd: repo });
      execFileSync('git', ['config', 'user.name', 'Release Test'], { cwd: repo });
      execFileSync('git', ['config', 'user.email', 'release-test@example.invalid'], { cwd: repo });
      const commit = (message, file) => {
        fs.writeFileSync(path.join(repo, file), `${message}\n`);
        execFileSync('git', ['add', file], { cwd: repo });
        execFileSync('git', ['commit', '--quiet', '-m', message], { cwd: repo });
      };

      commit('feat(old): before beta 9', 'a.txt');
      execFileSync('git', ['tag', 'v2.2.0-beta.9'], { cwd: repo });
      commit('feat(old): before beta 10', 'b.txt');
      execFileSync('git', ['tag', 'v2.2.0-beta.10'], { cwd: repo });

      // Commits after v2.2.0-beta.10
      commit('docs(smoke): record smoke results (#486)', 'c.txt');
      commit('ci: fall back to depot-macos-26 (#482)', 'd.txt');
      commit('perf(test): speed up vitest (#483)', 'e.txt');
      commit('fix(updater): recover when cached offer is stale (#481)', 'f.txt');
      commit('feat(recording): add Tap or hold mode (Wave C-8) (#485)', 'g.txt');
      commit('perf(macos): macOS idle CPU stays low (#487)', 'h.txt');

      const bullets = extractBetaCommitHighlights({ cwd: repo, currentTag: 'v2.2.0-beta.11' });
      assert.deepEqual(bullets, [
        '- macOS idle CPU stays low',
        '- Add Tap or hold mode',
        '- Recover when cached offer is stale',
      ]);

      assert.equal(
        resolveUpdaterNotes({
          channel: 'beta',
          version: '2.2.0-beta.11',
          tag: 'v2.2.0-beta.11',
          root: repo,
        }),
        '- macOS idle CPU stays low\n- Add Tap or hold mode\n- Recover when cached offer is stale',
      );
    } finally {
      fs.rmSync(repo, { recursive: true, force: true });
    }
  });

  it('falls back to placeholder when beta has no user-facing commits since previous tag', () => {
    const repo = fs.mkdtempSync(path.join(os.tmpdir(), 'voicetypr-beta-empty-notes-'));
    try {
      execFileSync('git', ['init', '--quiet'], { cwd: repo });
      execFileSync('git', ['config', 'user.name', 'Release Test'], { cwd: repo });
      execFileSync('git', ['config', 'user.email', 'release-test@example.invalid'], { cwd: repo });
      fs.writeFileSync(path.join(repo, 'a.txt'), 'a\n');
      execFileSync('git', ['add', 'a.txt'], { cwd: repo });
      execFileSync('git', ['commit', '--quiet', '-m', 'chore: base'], { cwd: repo });
      execFileSync('git', ['tag', 'v2.2.0-beta.10'], { cwd: repo });
      fs.writeFileSync(path.join(repo, 'b.txt'), 'b\n');
      execFileSync('git', ['add', 'b.txt'], { cwd: repo });
      execFileSync('git', ['commit', '--quiet', '-m', 'ci: tweak runner'], { cwd: repo });

      assert.equal(
        resolveUpdaterNotes({
          channel: 'beta',
          version: '2.2.0-beta.11',
          tag: 'v2.2.0-beta.11',
          root: repo,
        }),
        'See the release notes for v2.2.0-beta.11',
      );
    } finally {
      fs.rmSync(repo, { recursive: true, force: true });
    }
  });
});
