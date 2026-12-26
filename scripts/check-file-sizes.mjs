// A fast monolith ratchet: new files stay small, and grandfathered files can
// only shrink. This is a guardrail, not a substitute for cohesive design.
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync, promises as fs } from 'node:fs';
import { dirname, join, relative, sep } from 'node:path';
import { performance } from 'node:perf_hooks';

const PRODUCTION_CEILING = 600;
const TEST_CEILING = 700;
const SKIP_DIRECTORIES = new Set(['node_modules', 'target', 'dist', 'vendor']);
const root = process.cwd();
const ratchetPath = join(root, 'scripts', 'file-size-ratchet.json');
const args = new Set(process.argv.slice(2));
const update = args.has('--update');
const strictClean = args.has('--strict-clean');
const allowRaise = args.has('--allow-raise');
const unknown = process.argv.slice(2).filter((arg) => !['--update', '--strict-clean', '--allow-raise'].includes(arg));
if (unknown.length) {
  console.error(`unknown argument${unknown.length === 1 ? '' : 's'}: ${unknown.join(', ')}`);
  process.exit(2);
}

function posixPath(path) {
  return path.split(sep).join('/');
}

function isTestFile(path) {
  const name = path.split('/').pop();
  return path.includes('/tests/') || name.endsWith('.test.ts') || name.endsWith('.test.tsx') || (name.endsWith('.rs') && name.includes('test'));
}

function ceilingFor(path) {
  return isTestFile(path) ? TEST_CEILING : PRODUCTION_CEILING;
}

async function lineCount(path) {
  const source = await fs.readFile(path);
  if (source.length === 0) return 0;
  let lines = 0, index = -1;
  while ((index = source.indexOf(10, index + 1)) !== -1) lines++;
  return source[source.length - 1] === 10 ? lines : lines + 1;
}

function scanDirectory(base, predicate) {
  const files = [];
  if (!existsSync(base)) return files;
  const pending = [base];
  while (pending.length) {
    const dir = pending.pop();
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) {
        if (!SKIP_DIRECTORIES.has(entry.name)) pending.push(path);
      } else if (entry.isFile() && predicate(entry.name)) {
        files.push(path);
      }
    }
  }
  return files;
}

async function scanFiles() {
  const paths = [
    ...scanDirectory(join(root, 'src'), (name) => name.endsWith('.ts') || name.endsWith('.tsx')),
    ...scanDirectory(join(root, 'src-tauri', 'src'), (name) => name.endsWith('.rs')),
    ...scanDirectory(join(root, 'src-tauri', 'crates', 'voicetypr-cloud-stt', 'src'), (name) => name.endsWith('.rs')),
  ];
  const files = new Array(paths.length);
  let next = 0;
  async function worker() {
    while (next < paths.length) {
      const index = next++;
      const path = paths[index];
      const rel = posixPath(relative(root, path));
      files[index] = { path, rel, lines: await lineCount(path), ceiling: ceilingFor(rel) };
    }
  }
  await Promise.all(Array.from({ length: Math.min(32, paths.length) }, worker));
  return files.sort((a, b) => (a.rel < b.rel ? -1 : a.rel > b.rel ? 1 : 0));
}

function readRatchet() {
  if (!existsSync(ratchetPath)) return {};
  const parsed = JSON.parse(readFileSync(ratchetPath, 'utf8'));
  if (!parsed || Array.isArray(parsed) || typeof parsed !== 'object') {
    throw new Error(`${posixPath(relative(root, ratchetPath))} must be a JSON object mapping paths to line caps`);
  }
  for (const [path, cap] of Object.entries(parsed)) {
    if (!Number.isInteger(cap) || cap < 1) throw new Error(`${path}: ratchet cap must be a positive integer`);
  }
  return parsed;
}

function sortedObject(object) {
  return Object.fromEntries(Object.entries(object).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));
}

function writeRatchet(ratchet) {
  mkdirSync(dirname(ratchetPath), { recursive: true });
  writeFileSync(ratchetPath, `${JSON.stringify(sortedObject(ratchet), null, 2)}\n`);
}

function updatedRatchet(files, current) {
  const next = {};
  for (const file of files) {
    if (file.lines <= file.ceiling) continue;
    if (Object.hasOwn(current, file.rel)) {
      next[file.rel] = allowRaise ? file.lines : Math.min(current[file.rel], file.lines);
    } else {
      next[file.rel] = file.lines;
    }
  }
  return sortedObject(next);
}

function check(files, ratchet) {
  let failures = 0;
  let notes = 0;
  const fail = (message) => {
    console.error(message);
    failures++;
  };
  const note = (message) => {
    console.error(`note: ${message}`);
    notes++;
    if (strictClean) failures++;
  };

  for (const file of files) {
    const ratcheted = Object.hasOwn(ratchet, file.rel);
    const cap = ratcheted ? ratchet[file.rel] : file.ceiling;
    if (file.lines > cap) {
      const kind = isTestFile(file.rel) ? 'test' : 'production';
      const source = ratcheted ? `ratchet cap ${cap}` : `${kind} ceiling ${cap}`;
      fail(`${file.rel}: ${file.lines} lines exceeds ${source}; split it into cohesive modules; do not grow oversized files`);
    }
  }

  const scanned = new Map(files.map((file) => [file.rel, file]));
  for (const [path, cap] of Object.entries(ratchet)) {
    const file = scanned.get(path);
    if (!file) {
      note(`${path} is in the file-size ratchet but no longer exists; run node scripts/check-file-sizes.mjs --update`);
    } else if (file.lines <= file.ceiling) {
      note(`${path} is now ${file.lines} lines, at/below its ${file.ceiling}-line ceiling; run node scripts/check-file-sizes.mjs --update`);
    } else if (file.lines < cap) {
      note(`${path} shrank from cap ${cap} to ${file.lines} lines; run node scripts/check-file-sizes.mjs --update to tighten the ratchet`);
    }
  }
  return { failures, notes };
}

const started = performance.now();
try {
  const files = await scanFiles();
  let ratchet = readRatchet();
  if (update) {
    ratchet = updatedRatchet(files, ratchet);
    writeRatchet(ratchet);
    console.log(`updated ${posixPath(relative(root, ratchetPath))} with ${Object.keys(ratchet).length} entr${Object.keys(ratchet).length === 1 ? 'y' : 'ies'}`);
  }
  const { failures } = check(files, ratchet);
  const elapsed = performance.now() - started;
  console.log(`file-size ratchet: scanned ${files.length} files, ${Object.keys(ratchet).length} grandfathered, in ${elapsed.toFixed(1)}ms`);
  if (failures) process.exitCode = 1;
} catch (error) {
  console.error(error instanceof Error ? error.message : error);
  process.exitCode = 1;
}
