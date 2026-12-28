import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
  DEPOT_FALLBACK_RUN_NAME,
  NOT_ACQUIRED,
  canDispatchDepotFallback,
  classifyAttempt,
  executeRetry,
  failedJobs,
  isDepotMacosFallbackEligible,
  isRunnerCapacity,
  retryPlan,
  summaryLines,
  whyNotRetry,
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

  it('marks main macos-15 capacity misses eligible for Depot fallback, never PR-only lanes, windows-only, or fallback runs', async () => {
    const macHosted = { name: 'native / macos-checks', labels: ['macos-15'], capacity: true };
    const macScoped = { name: 'native / rust-speech-cpu-macos', labels: ['macos-15'], capacity: true };
    const macDepot = { name: 'native / macos-checks', labels: ['depot-macos-26'], capacity: true };
    const winHosted = { name: 'native / windows-checks', labels: ['windows-2022'], capacity: true };
    const prReturnProbe = { name: 'native / return-probe-rows', labels: ['depot-windows-2022-16'], capacity: true };
    const prStopStage = { name: 'native / stop-stage-rows', labels: ['depot-windows-2022-16'], capacity: true };

    assert.equal(isDepotMacosFallbackEligible([macHosted]), true);
    assert.equal(isDepotMacosFallbackEligible([macHosted, winHosted]), true);
    assert.equal(isDepotMacosFallbackEligible([macScoped]), false);
    assert.equal(isDepotMacosFallbackEligible([macHosted, prReturnProbe]), false);
    assert.equal(isDepotMacosFallbackEligible([macHosted, prStopStage]), false);
    assert.equal(isDepotMacosFallbackEligible([winHosted]), false);
    assert.equal(isDepotMacosFallbackEligible([macDepot]), false);
    assert.equal(isDepotMacosFallbackEligible([macHosted, macDepot]), false);

    const plan = retryPlan(1, [macHosted]);
    assert.equal(plan.action, 'retry');
    assert.equal(plan.depotMacosFallback, true);
    assert.match(summaryLines(plan).join('\n'), /dispatches one fallback run on depot-macos-26/);

    // Even if native-ci.yml@main ignored use_depot_macos (still macos-15) or Windows starved on a fallback run,
    // alreadyDepotFallback suppresses another automatic retry to guarantee a strict single-retry cap.
    assert.equal(retryPlan(1, [macHosted], { alreadyDepotFallback: true }).action, 'exhausted');
    assert.equal(retryPlan(1, [winHosted], { alreadyDepotFallback: true }).action, 'exhausted');

    // Belt-and-suspenders: whyNotRetry also rejects a Depot fallback run by display_title.
    const skipReason = await whyNotRetry(async () => {
      throw new Error('should not query runs');
    }, { id: 55, display_title: DEPOT_FALLBACK_RUN_NAME, status: 'completed', run_attempt: 1, conclusion: 'cancelled' });
    assert.match(skipReason, /already a Depot macOS fallback run/);
  });

  it('dispatches ci.yml with use_depot_macos=true (preserving include_intel) for same-repo branches whose tip matches head_sha', async () => {
    const calls = [];
    const run = {
      id: 99,
      head_branch: 'fix/updater-stale-offer',
      head_sha: 'abcdef1234567890',
      repository: { full_name: 'ideaplexa/voicetypr' },
      head_repository: { full_name: 'ideaplexa/voicetypr' },
    };
    const request = async (method, path, body) => {
      calls.push({ method, path, body });
      if (path === '/git/ref/heads/fix/updater-stale-offer') return { object: { sha: run.head_sha } };
      return null;
    };
    const plan = retryPlan(1, [{ name: 'native / macos-checks', labels: ['macos-15'], capacity: true }]);
    const message = await executeRetry(request, run, plan, { includeIntel: true });
    assert.match(message, /Dispatched ci\.yml on fix\/updater-stale-offer .* use_depot_macos=true/);
    assert.deepEqual(calls, [
      { method: 'GET', path: '/git/ref/heads/fix/updater-stale-offer', body: undefined },
      {
        method: 'POST',
        path: '/actions/workflows/ci.yml/dispatches',
        body: { ref: 'fix/updater-stale-offer', inputs: { use_depot_macos: 'true', include_intel: 'true' } },
      },
    ]);
  });

  it('skips Depot dispatch on moved branch or 404 deleted branch, and falls back to rerun-failed-jobs on transient 500 ref error', async () => {
    const baseRun = {
      id: 100,
      head_branch: 'feat/test',
      head_sha: '1111111111111111',
      repository: { full_name: 'ideaplexa/voicetypr' },
      head_repository: { full_name: 'ideaplexa/voicetypr' },
    };
    const plan = retryPlan(1, [{ name: 'native / macos-checks', labels: ['macos-15'], capacity: true }]);

    const movedCalls = [];
    const movedMsg = await executeRetry(
      async (method, path) => {
        movedCalls.push(`${method} ${path}`);
        return { object: { sha: '2222222222222222' } };
      },
      baseRun,
      plan,
    );
    assert.match(movedMsg, /moved past 1111111/);
    assert.deepEqual(movedCalls, ['GET /git/ref/heads/feat/test']);

    const deletedCalls = [];
    const deletedMsg = await executeRetry(
      async (method, path) => {
        deletedCalls.push(`${method} ${path}`);
        const err = new Error('HTTP 404');
        err.status = 404;
        throw err;
      },
      baseRun,
      plan,
    );
    assert.match(deletedMsg, /no longer exists/);
    assert.deepEqual(deletedCalls, ['GET /git/ref/heads/feat/test']);

    const transientCalls = [];
    const transientMsg = await executeRetry(
      async (method, path) => {
        transientCalls.push(`${method} ${path}`);
        if (path.startsWith('/git/ref/')) {
          const err = new Error('HTTP 500');
          err.status = 500;
          throw err;
        }
        return null;
      },
      baseRun,
      plan,
    );
    assert.match(transientMsg, /Could not verify feat\/test .* re-ran the failed jobs of run 100/);
    assert.deepEqual(transientCalls, [
      'GET /git/ref/heads/feat/test',
      'POST /actions/runs/100/rerun-failed-jobs',
    ]);
  });

  it('keeps fork PRs and windows-only capacity misses on rerun-failed-jobs, falls back on 422, and avoids double recovery on ambiguous 502', async () => {
    const forkRun = {
      id: 101,
      head_branch: 'patch-1',
      head_sha: 'aaaaaaa000000000',
      repository: { full_name: 'ideaplexa/voicetypr' },
      head_repository: { full_name: 'someone-else/voicetypr' },
    };
    assert.equal(canDispatchDepotFallback(forkRun), false);
    const macPlan = retryPlan(1, [{ name: 'native / macos-checks', labels: ['macos-15'], capacity: true }]);
    const forkCalls = [];
    await executeRetry(
      async (method, path) => {
        forkCalls.push(`${method} ${path}`);
        return null;
      },
      forkRun,
      macPlan,
    );
    assert.deepEqual(forkCalls, ['POST /actions/runs/101/rerun-failed-jobs']);

    const sameRepoRun = { ...forkRun, id: 102, head_repository: forkRun.repository };
    const winPlan = retryPlan(1, [{ name: 'native / windows-checks', labels: ['windows-2022'], capacity: true }]);
    const winCalls = [];
    await executeRetry(
      async (method, path) => {
        winCalls.push(`${method} ${path}`);
        return null;
      },
      sameRepoRun,
      winPlan,
    );
    assert.deepEqual(winCalls, ['POST /actions/runs/102/rerun-failed-jobs']);

    const staleBranchCalls = [];
    const fallbackMsg = await executeRetry(
      async (method, path) => {
        staleBranchCalls.push(`${method} ${path}`);
        if (path.startsWith('/git/ref/')) return { object: { sha: sameRepoRun.head_sha } };
        if (path.endsWith('/dispatches')) {
          const err = new Error('POST /actions/workflows/ci.yml/dispatches: HTTP 422');
          err.status = 422;
          throw err;
        }
        return null;
      },
      sameRepoRun,
      macPlan,
    );
    assert.match(fallbackMsg, /Could not dispatch Depot fallback .* re-ran the failed jobs of run 102/);
    assert.deepEqual(staleBranchCalls, [
      'GET /git/ref/heads/patch-1',
      'POST /actions/workflows/ci.yml/dispatches',
      'POST /actions/runs/102/rerun-failed-jobs',
    ]);

    // Ambiguous 502: never also call rerun-failed-jobs (avoids duplicate recovery even if
    // GitHub accepted the dispatch or latest-run listing lags).
    const ambiguousCalls = [];
    const ambiguousMsg = await executeRetry(
      async (method, path) => {
        ambiguousCalls.push(`${method} ${path}`);
        if (path.startsWith('/git/ref/')) return { object: { sha: sameRepoRun.head_sha } };
        if (path.endsWith('/dispatches')) {
          const err = new Error('POST /actions/workflows/ci.yml/dispatches: HTTP 502');
          err.status = 502;
          throw err;
        }
        return null;
      },
      sameRepoRun,
      macPlan,
    );
    assert.match(ambiguousMsg, /ambiguous error.*skipping in-place rerun/);
    assert.deepEqual(ambiguousCalls, [
      'GET /git/ref/heads/patch-1',
      'POST /actions/workflows/ci.yml/dispatches',
    ]);
  });
});
