import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, it } from 'node:test';

import {
  NOT_ACQUIRED,
  classifyAttempt,
  failedJobs,
  isRunnerCapacity,
  rerun,
  retryPlan,
  summaryLines,
} from './runner-capacity.mjs';

const notAcquired = [
  `The job ${NOT_ACQUIRED} of type hosted even after multiple attempts`,
  'Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times.',
];

describe('runner capacity', () => {
  it('classifies every native lane, ignoring skipped gates but never a failed sibling', async () => {
    const jobs = ['macos-checks', 'macos-rc', 'macos-bundle', 'windows-checks', 'windows-bundle', 'windows-haswell-sde',
      'build-macos', 'build-windows'].map((name, id) => ({
      id, name: `native / ${name}`, status: 'completed',
      conclusion: name.startsWith('build-') ? 'skipped' : 'cancelled',
      steps: [], runner_name: '',
    }));
    const request = async (method, path) => {
      assert.equal(method, 'GET');
      if (path === '/actions/runs/42/attempts/1/jobs?per_page=100&page=1') return { jobs };
      assert.match(path, /^\/check-runs\/[0-5]\/annotations\?per_page=100&page=1$/);
      return notAcquired.map((message) => ({ message }));
    };
    const plan = retryPlan(1, await classifyAttempt(request, 42, 1));
    assert.equal(plan.action, 'retry');
    assert.deepEqual(plan.capacity, jobs.slice(0, 6).map((job) => job.name));
    jobs[5].conclusion = 'failure';
    jobs[5].runner_name = 'GitHub Actions 1';
    jobs[5].steps = [{ name: 'Transcribe on Haswell' }];
    const mixed = retryPlan(1, await classifyAttempt(request, 42, 1));
    assert.equal(mixed.action, 'real-failure');
    assert.deepEqual(mixed.real.map((job) => job.name), ['native / windows-haswell-sde']);
  });

  it('only a job that never got a runner or a step counts as capacity', () => {
    const neverStarted = { steps: [], runner_name: '' };
    assert.equal(isRunnerCapacity(neverStarted, notAcquired), true);
    assert.equal(isRunnerCapacity({ steps: [], runner_name: null }, notAcquired), true);
    assert.equal(isRunnerCapacity(neverStarted, ['The run was canceled by @someone.']), false);
    assert.equal(isRunnerCapacity({ steps: [{ name: 'Set up job' }], runner_name: 'GitHub Actions 1' }, notAcquired), false);
    assert.equal(isRunnerCapacity({ steps: [], runner_name: 'GitHub Actions 1' }, notAcquired), false);
  });

  it('looks only at finished jobs that failed, were cancelled or timed out', () => {
    const jobs = [
      { name: 'a', status: 'completed', conclusion: 'success' },
      { name: 'b', status: 'completed', conclusion: 'skipped' },
      { name: 'c', status: 'in_progress', conclusion: null },
      { name: 'd', status: 'completed', conclusion: 'failure' },
      { name: 'e', status: 'completed', conclusion: 'cancelled' },
      { name: 'f', status: 'completed', conclusion: 'timed_out' },
    ];
    assert.deepEqual(failedJobs(jobs).map((job) => job.name), ['d', 'e', 'f']);
  });

  it('retries once, only when every failure is runner capacity', () => {
    const mac = { name: 'native / build-macos', capacity: true };
    const windows = { name: 'native / build-windows', conclusion: 'failure', capacity: false };
    assert.equal(retryPlan(1, [mac]).action, 'retry');
    assert.equal(retryPlan(2, [mac]).action, 'exhausted');
    assert.equal(retryPlan(1, [mac, windows]).action, 'real-failure');
    assert.equal(retryPlan(1, [windows]).action, 'none');
    assert.equal(retryPlan(1, []).action, 'none');
  });

  it('the summary names a capacity job as not a build failure and a real one as real', () => {
    const text = summaryLines(retryPlan(1, [
      { name: 'native / build-macos', capacity: true },
      { name: 'native / build-windows', conclusion: 'failure', capacity: false },
    ])).join('\n');
    assert.match(text, /\*\*native \/ build-macos\*\*: GitHub had no runner for it, so it never started\. This is not a build failure\./);
    assert.match(text, /\*\*native \/ build-windows\*\*: failed, and not for lack of a runner\./);
    assert.match(text, /not re-run automatically/);
  });

  async function simulateRetry({ run = {}, jobs = [], superseded = false, retried = false } = {}) {
    const posts = [];
    let reads = 0;
    await rerun('42', async (method, path, body) => {
      if (method === 'POST') {
        posts.push({ path, body });
        return;
      }
      if (path === '/actions/runs/42') {
        reads += 1;
        return {
          id: 42, event: 'push', head_branch: 'main', path: '.github/workflows/ci.yml',
          status: 'completed', conclusion: 'cancelled', run_attempt: retried && reads === 2 ? 2 : 1,
          ...run,
        };
      }
      if (path.startsWith('/actions/workflows/ci.yml/runs?')) {
        return { workflow_runs: [{ id: superseded && reads === 2 ? 43 : 42 }] };
      }
      if (path === '/actions/runs/42/attempts/1/jobs?per_page=100&page=1') return { jobs };
      assert.match(path, /^\/check-runs\/\d+\/annotations/);
      return notAcquired.map((message) => ({ message }));
    });
    return posts;
  }

  const mac = {
    id: 1, name: 'native / macos-checks', status: 'completed', conclusion: 'cancelled',
    steps: [], runner_name: '', labels: ['macos-15'],
  };
  const win = { ...mac, id: 2, name: 'native / windows-checks', labels: ['windows-2022'] };

  it('only retries failed jobs in place for starved GitHub lanes, including main Mac and fork PRs', async () => {
    for (const run of [
      { event: 'push' }, { event: 'schedule' }, { event: 'workflow_dispatch', display_title: 'CI' },
      { event: 'pull_request', head_repository: { full_name: 'outside/fork' } },
    ]) {
      for (const jobs of [[mac], [win], [mac, win]]) {
        assert.deepEqual(await simulateRetry({ run, jobs }), [
          { path: '/actions/runs/42/rerun-failed-jobs', body: {} },
        ]);
      }
    }
    const workflow = readFileSync(new URL('../workflows/ci-runner-retry.yml', import.meta.url), 'utf8');
    assert.match(workflow, /run: node .github\/scripts\/runner-capacity.mjs rerun "\$RUN_ID"/);
    assert.doesNotMatch(workflow, /depot|dispatches|gh workflow run/i);
    const helper = readFileSync(new URL('./runner-capacity.mjs', import.meta.url), 'utf8');
    assert.deepEqual(helper.match(/.*\/dispatches.*/g)?.map((line) => line.trim()), [
      "await request('POST', `/actions/workflows/${RETRY_WORKFLOW}/dispatches`, {",
    ]);
    assert.ok(helper.includes("const RETRY_WORKFLOW = 'ci-runner-retry.yml'"));
  });

  it('does not replay paid runs, superseded runs, second attempts or real failures', async () => {
    for (const options of [
      { run: { event: 'workflow_dispatch', display_title: 'CI (Depot macOS release check)' } },
      { run: { event: 'workflow_dispatch', display_title: 'CI (Depot macOS fallback)' } },
      { run: { run_attempt: 2 } }, { superseded: true }, { retried: true },
      { jobs: [mac, { ...win, runner_name: 'GitHub Actions 1' }] },
      { jobs: [mac, { ...win, labels: ['depot-windows-2022-16'], conclusion: 'success' }] },
      { jobs: [{ ...mac, labels: ['depot-macos-26'] }] },
    ]) {
      assert.deepEqual(await simulateRetry({ jobs: [mac], ...options }), []);
    }
    assert.equal(retryPlan(1, [{ ...win, capacity: true }], { useDepot: true }).action, 'manual');
  });
});
