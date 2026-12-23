import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { NOT_ACQUIRED, classifyAttempt, failedJobs, isRunnerCapacity, retryPlan, summaryLines } from './runner-capacity.mjs';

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
});
