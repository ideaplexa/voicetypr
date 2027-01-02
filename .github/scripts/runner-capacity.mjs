// Tells a job GitHub never started (no hosted runner within its ~15 min
// acquisition window) from a real failure, and re-runs such a CI run once.
//   node runner-capacity.mjs summarize    in the CI run itself (GITHUB_RUN_ID / GITHUB_RUN_ATTEMPT)
//   node runner-capacity.mjs rerun <id>   from ci-runner-retry.yml, after the run has finished
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const NOT_ACQUIRED = 'was not acquired by Runner';
const FAILED = new Set(['failure', 'cancelled', 'timed_out']);
const RETRY_WORKFLOW = 'ci-runner-retry.yml';
const CI_WORKFLOW_PATH = '.github/workflows/ci.yml';

export function isRunnerCapacity(job, annotationMessages) {
  return (
    (job.steps ?? []).length === 0 &&
    !job.runner_name &&
    annotationMessages.some((message) => message.includes(NOT_ACQUIRED))
  );
}

export function failedJobs(jobs) {
  return jobs.filter((job) => job.status === 'completed' && FAILED.has(job.conclusion));
}

// Include skipped downstream jobs when checking older runs for paid lanes.
function usesDepot(job) {
  return job.labels?.some((label) => label.startsWith('depot-'));
}

export function retryPlan(attempt, classified, { useDepot = false } = {}) {
  const capacity = classified.filter((job) => job.capacity).map((job) => job.name);
  const real = classified.filter((job) => !job.capacity);
  if (capacity.length === 0) return { action: 'none', capacity, real };
  if (real.length > 0) return { action: 'real-failure', capacity, real };
  if (useDepot || classified.some(usesDepot)) {
    return { action: 'manual', capacity, real };
  }
  return { action: attempt === 1 ? 'retry' : 'exhausted', capacity, real };
}

export function summaryLines(plan) {
  const lines = ['### Runner capacity', ''];
  for (const name of plan.capacity) {
    lines.push(`- **${name}**: GitHub had no runner for it, so it never started. This is not a build failure.`);
  }
  for (const { name, conclusion } of plan.real) {
    const outcome = conclusion === 'timed_out' ? 'timed out' : conclusion === 'cancelled' ? 'was cancelled' : 'failed';
    lines.push(`- **${name}**: ${outcome}, and not for lack of a runner.`);
  }
  lines.push('');
  if (plan.action === 'manual') {
    lines.push('Paid runner jobs require a manual retry.');
  } else if (plan.action === 'retry') {
    lines.push('Only runner capacity failed, so CI re-runs the failed jobs once when this run finishes.');
  } else if (plan.action === 'exhausted') {
    lines.push('GitHub had no runner on the automatic retry either. Re-run the failed jobs by hand later.');
  } else if (plan.action === 'real-failure') {
    lines.push('A real failure is in this run, so it is not re-run automatically.');
  }
  return lines;
}

export function api() {
  const token = process.env.GITHUB_TOKEN;
  const base = `${process.env.GITHUB_API_URL ?? 'https://api.github.com'}/repos/${process.env.GITHUB_REPOSITORY}`;
  return async (method, path, body) => {
    const response = await fetch(`${base}${path}`, {
      method,
      headers: {
        accept: 'application/vnd.github+json',
        authorization: `Bearer ${token}`,
        'x-github-api-version': '2022-11-28',
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!response.ok) {
      const error = new Error(`${method} ${path}: HTTP ${response.status}`);
      error.status = response.status;
      throw error;
    }
    return response.status === 204 ? null : response.json().catch(() => null);
  };
}

async function listAttemptJobs(request, runId, attempt) {
  const jobs = [];
  for (let page = 1; ; page += 1) {
    const result = await request('GET', `/actions/runs/${runId}/attempts/${attempt}/jobs?per_page=100&page=${page}`);
    jobs.push(...result.jobs);
    if (result.jobs.length < 100) break;
  }
  return jobs;
}

export async function classifyAttempt(request, runId, attempt, preloadedJobs = null) {
  const jobs = preloadedJobs ?? (await listAttemptJobs(request, runId, attempt));
  const classified = [];
  for (const job of failedJobs(jobs)) {
    const annotations = [];
    for (let page = 1; ; page += 1) {
      const result = await request('GET', `/check-runs/${job.id}/annotations?per_page=100&page=${page}`);
      annotations.push(...result);
      if (result.length < 100) break;
    }
    classified.push({
      name: job.name,
      conclusion: job.conclusion,
      labels: job.labels ?? [],
      capacity: isRunnerCapacity(job, annotations.map((annotation) => annotation.message ?? '')),
    });
  }
  return classified;
}

function writeSummary(lines) {
  const text = `${lines.join('\n')}\n`;
  if (process.env.GITHUB_STEP_SUMMARY) fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, text);
  process.stdout.write(text);
}

async function summarize() {
  const request = api();
  const runId = process.env.GITHUB_RUN_ID;
  const attempt = Number(process.env.GITHUB_RUN_ATTEMPT);
  const useDepot = process.env.USE_DEPOT_MACOS === 'true';
  const plan = retryPlan(attempt, await classifyAttempt(request, runId, attempt), { useDepot });
  const lines = summaryLines(plan);
  if (plan.action === 'retry') {
    try {
      await request('POST', `/actions/workflows/${RETRY_WORKFLOW}/dispatches`, {
        ref: process.env.RETRY_REF,
        inputs: { run_id: String(runId) },
      });
    } catch (error) {
      lines.push('', `The automatic retry could not be started (${error.message}). Re-run the failed jobs by hand.`);
    }
  }
  writeSummary(lines);
}

// CI's push, dispatch and pull request runs of one branch can replace each other, so any newer run wins.
export async function whyNotRetry(request, run) {
  if (run.event === 'workflow_dispatch' && run.display_title !== 'CI') {
    return `Run ${run.id} is not a standard GitHub-hosted dispatch; nothing to retry.`;
  }
  if (run.status !== 'completed' || run.run_attempt !== 1 || !['failure', 'cancelled'].includes(run.conclusion)) {
    return `Run ${run.id} is on attempt ${run.run_attempt} (${run.status}, ${run.conclusion}); nothing to retry.`;
  }
  const query = new URLSearchParams({ branch: run.head_branch, per_page: '1' });
  const latest = await request('GET', `/actions/workflows/ci.yml/runs?${query}`);
  if (latest.workflow_runs[0]?.id !== run.id) return `A newer CI run replaced run ${run.id}; it is not re-run.`;
  return null;
}

export async function rerun(runId, request = api()) {
  if (!/^\d+$/.test(runId ?? '')) throw new Error('rerun needs a numeric run id');
  let run = await request('GET', `/actions/runs/${runId}`);
  if (run.path !== CI_WORKFLOW_PATH) throw new Error(`run ${runId} is not a CI run`);
  while (run.status !== 'completed') {
    await new Promise((resolve) => setTimeout(resolve, 60_000));
    run = await request('GET', `/actions/runs/${runId}`);
  }
  const reason = await whyNotRetry(request, run);
  if (reason) return [reason];
  const jobs = await listAttemptJobs(request, runId, 1);
  const useDepot = jobs.some(usesDepot);
  const plan = retryPlan(1, await classifyAttempt(request, runId, 1, jobs), { useDepot });
  if (plan.action !== 'retry') return summaryLines(plan);
  // Read again just before the re-run: a person may have re-run it, or a newer run started.
  const latestRun = await request('GET', `/actions/runs/${runId}`);
  const again = await whyNotRetry(request, latestRun);
  if (again) return [again];
  await request('POST', `/actions/runs/${runId}/rerun-failed-jobs`, {});
  return [...summaryLines(plan), '', `Re-ran the failed jobs of run ${runId}.`];
}

const isEntrypoint = process.argv[1] && fileURLToPath(import.meta.url) === path.resolve(process.argv[1]);
if (isEntrypoint) {
  const [mode, runId] = process.argv.slice(2);
  const work =
    mode === 'summarize'
      ? summarize()
      : mode === 'rerun'
        ? rerun(runId).then(writeSummary)
        : Promise.reject(new Error(`unknown mode ${mode}`));
  work.catch((error) => {
    console.error(`::error::${error.message}`);
    process.exitCode = 1;
  });
}
