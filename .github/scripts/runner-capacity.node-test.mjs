import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import { NOT_ACQUIRED, failedJobs, isRunnerCapacity, retryPlan, summaryLines } from './runner-capacity.mjs';

const notAcquired = [
  `The job ${NOT_ACQUIRED} of type hosted even after multiple attempts`,
  'Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times.',
];

describe('runner capacity', () => {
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
