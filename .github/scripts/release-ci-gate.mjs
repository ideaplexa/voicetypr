import { execFileSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { classifyChangedFiles, isReleaseBranch, isReleaseFrontendPath } from './classify-ci-changes.mjs';

const FRONTEND = ['changes', 'workflow', 'frontend'];
const FULL = [...FRONTEND, 'native / build-macos', 'native / build-windows'];
const SHA = /^[a-f0-9]{40}$/;
const RUNS = 'actions/workflows/ci.yml/runs?status=success&per_page=100';

function readPages(endpoint, paginate = true) {
  const result = execFileSync('gh', [
    'api', ...(paginate ? ['--paginate', '--slurp'] : []), `repos/${process.env.GITHUB_REPOSITORY}/${endpoint}`,
  ], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
  return paginate ? JSON.parse(result) : [JSON.parse(result)];
}

function git(cwd, ...args) {
  return execFileSync('git', args, { cwd, encoding: 'utf8' });
}

// --raw -z gives both path and mode. With rename detection disabled a rename
// includes a deletion, which is always refused, even between two UI paths.
export function isReleaseFrontendDiff(raw) {
  const fields = raw.split('\0');
  if (fields.pop() !== '' || !fields.length || fields.length % 2 !== 0) return false;
  const paths = [];
  for (let i = 0; i < fields.length; i += 2) {
    const record = /^:(000000|100644) 100644 [0-9a-f]{40} [0-9a-f]{40} ([AM])$/.exec(fields[i]);
    if (!record || (record[1] === '000000') !== (record[2] === 'A')) return false;
    if (!isReleaseFrontendPath(fields[i + 1])) return false;
    paths.push(fields[i + 1]);
  }
  return !classifyChangedFiles(paths).nativeRequired;
}

function succeeded(item) {
  return item.status === 'completed' && item.conclusion === 'success';
}

export function verifyReleaseCi({ sha, ref, repository, cwd = process.cwd(), read = readPages }) {
  if (!SHA.test(sha) || !repository || git(cwd, 'rev-parse', 'HEAD').trim() !== sha) {
    throw new Error('Expected the exact dispatched commit to be checked out.');
  }

  function runs(query, paginate = true) {
    return read(`${RUNS}&${query}`, paginate).flatMap((page) => page.workflow_runs).filter((run) =>
      succeeded(run) && ['push', 'workflow_dispatch', 'schedule'].includes(run.event) &&
      run.path === '.github/workflows/ci.yml' && run.head_repository?.full_name === repository &&
      SHA.test(run.head_sha) && Number.isSafeInteger(run.id));
  }

  function passedJobs(run) {
    const jobs = read(`actions/runs/${run.id}/jobs?per_page=100`).flatMap((page) => page.jobs);
    const passed = new Set(jobs.filter(succeeded).map((job) => job.name));
    return { full: FULL.every((name) => passed.has(name)), frontend: FRONTEND.every((name) => passed.has(name)) };
  }

  const branch = ref?.slice('refs/heads/'.length);
  let frontend;
  for (const run of runs(`head_sha=${sha}`)) {
    if (run.head_sha !== sha) continue;
    const passed = passedJobs(run);
    if (passed.full) return { kind: 'exact', run: run.id };
    if (run.head_branch === branch && passed.frontend) frontend = run.id;
  }

  const tree = git(cwd, 'rev-parse', `${sha}^{tree}`).trim();
  // Preserve the existing tree search window of 100 successful runs per event.
  for (const event of ['workflow_dispatch', 'push']) {
    for (const run of runs(`event=${event}`, false)) {
      if (run.event !== event || run.head_sha === sha || run.head_commit?.tree_id !== tree) continue;
      const [commit] = read(`git/commits/${run.head_sha}`, false);
      if (commit.sha !== run.head_sha || commit.tree.sha !== tree) continue;
      const passed = passedJobs(run);
      if (passed.full) return { kind: 'tree', run: run.id, tree };
    }
  }

  if (frontend && isReleaseBranch(ref) && git(cwd, 'rev-parse', '--is-shallow-repository').trim() === 'false') {
    const history = git(cwd, 'rev-list', '--first-parent', '--max-count=26', sha).trim().split('\n');
    for (const base of history.slice(1)) {
      if (!SHA.test(base)) throw new Error('Invalid first-parent history.');
      for (const run of runs(`head_sha=${base}&branch=${encodeURIComponent(branch)}`)) {
        if (run.head_sha !== base || run.head_branch !== branch) continue;
        if (!passedJobs(run).full) continue;

        // Use the nearest verified base. Never search farther back to mask an unsafe diff.
        const raw = git(cwd, 'diff', '--raw', '--no-abbrev', '--no-renames', '--ignore-submodules=none',
          '-z', base, sha, '--');
        if (!isReleaseFrontendDiff(raw)) throw new Error('Changes since full CI are outside the frontend allowlist.');
        return { kind: 'frontend', run: frontend, base, fullRun: run.id };
      }
    }
  }
  throw new Error('Missing full CI or eligible frontend and first-parent CI evidence.');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const { GITHUB_SHA: sha, GITHUB_REF: ref, GITHUB_REPOSITORY: repository } = process.env;
    const evidence = verifyReleaseCi({ sha, ref, repository });
    console.log(`Release CI verified for ${sha}: ${JSON.stringify(evidence)}`);
  } catch (error) {
    console.error(`::error::${error.message.split('\n')[0]} Dispatch full CI on the exact release commit and wait for it to pass.`);
    process.exitCode = 1;
  }
}
