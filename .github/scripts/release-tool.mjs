import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const VERSION_PATTERN = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/;
const RELEASE_TAG_PATTERN = /^v(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-beta\.([1-9]\d*))?$/;
const CONVENTIONAL_USER_COMMIT = /^(feat|fix|perf)(?:\(([^)]+)\))?!?:\s*(.+)$/;
const INTERNAL_COMMIT_SCOPES = new Set([
  'test',
  'tests',
  'ci',
  'dev',
  'agents',
  'smoke',
  'release',
  'polish-eval',
  'benchmarks',
  'benchmark',
  'bench',
  'eval',
  'deps',
]);
const RELEASE_TYPES = new Set(['current', 'patch', 'minor', 'major']);
const CHANNELS = new Set(['stable', 'beta']);
const MAX_HIGHLIGHTS = 5;
const MAX_NOTES_BYTES = 32 * 1024;

export function parseVersion(version) {
  const match = VERSION_PATTERN.exec(version);
  if (!match) throw new Error(`Invalid current version: ${version}`);
  return {
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
  };
}

export function calculateReleaseVersion({ current, channel, releaseType, betaNumber }) {
  if (!CHANNELS.has(channel)) throw new Error(`Unsupported release channel: ${channel}`);
  if (!RELEASE_TYPES.has(releaseType)) throw new Error(`Unsupported release type: ${releaseType}`);

  const parsed = parseVersion(current);
  let next;
  switch (releaseType) {
    case 'current':
      next = `${parsed.major}.${parsed.minor}.${parsed.patch}`;
      break;
    case 'patch':
      next = `${parsed.major}.${parsed.minor}.${parsed.patch + 1}`;
      break;
    case 'minor':
      next = `${parsed.major}.${parsed.minor + 1}.0`;
      break;
    case 'major':
      next = `${parsed.major + 1}.0.0`;
      break;
  }

  if (channel === 'beta') {
    if (releaseType === 'current') {
      throw new Error('Beta releases must target a newer major, minor, or patch version.');
    }
    if (!/^[1-9]\d*$/.test(betaNumber ?? '')) {
      throw new Error('beta_number must be a positive integer.');
    }
    next = `${next}-beta.${betaNumber}`;
  }

  return { version: next, tag: `v${next}` };
}

export function releaseTagRef(tag) {
  if (!tag.startsWith('v') || !VERSION_PATTERN.test(tag.slice(1))) {
    throw new Error(`Invalid release tag: ${tag}`);
  }
  return `refs/tags/${tag}`;
}

export function assertRemoteTagAvailable(
  tag,
  { cwd = process.cwd(), remote = 'origin', run = spawnSync } = {},
) {
  const ref = releaseTagRef(tag);
  const result = run('git', ['ls-remote', '--exit-code', '--tags', remote, ref], {
    cwd,
    encoding: 'utf8',
  });

  if (result.status === 2) return;
  if (result.status === 0) {
    throw new Error(`Tag ${tag} already exists. Use a different release type.`);
  }

  const detail = result.stderr?.trim() || `git exited with status ${result.status}`;
  throw new Error(`Failed to check tag ${tag}: ${detail}`);
}

export function applyReleaseVersion(root, version) {
  parseVersion(version);
  const packagePath = path.join(root, 'package.json');
  const cargoPath = path.join(root, 'src-tauri', 'Cargo.toml');

  const packageJson = JSON.parse(fs.readFileSync(packagePath, 'utf8'));
  packageJson.version = version;
  fs.writeFileSync(packagePath, `${JSON.stringify(packageJson, null, 2)}\n`);

  const cargo = fs.readFileSync(cargoPath, 'utf8');
  const updatedCargo = cargo.replace(/^version = "[^"]*"/m, `version = "${version}"`);
  if (updatedCargo === cargo && !cargo.includes(`version = "${version}"`)) {
    throw new Error('Could not find the package version in src-tauri/Cargo.toml.');
  }
  fs.writeFileSync(cargoPath, updatedCargo);
}

function compareReleaseTagsDesc(left, right) {
  const a = RELEASE_TAG_PATTERN.exec(left);
  const b = RELEASE_TAG_PATTERN.exec(right);
  if (!a || !b) return 0;
  for (let i = 1; i <= 3; i += 1) {
    const diff = Number(b[i]) - Number(a[i]);
    if (diff !== 0) return diff;
  }
  const aStable = a[4] === undefined ? 1 : 0;
  const bStable = b[4] === undefined ? 1 : 0;
  if (bStable !== aStable) return bStable - aStable;
  return Number(b[4] ?? 0) - Number(a[4] ?? 0);
}

function escapeRegExp(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

export function extractChangelogHighlights(changelog, version, maxBullets = MAX_HIGHLIGHTS) {
  const cleanVersion = version.replace(/^v/, '');
  const headingPattern = new RegExp(
    `^##\\s+v?${escapeRegExp(cleanVersion)}(?:\\s+\\([^)]*\\))?\\s*$`,
  );
  const lines = changelog.replace(/\r\n/g, '\n').split('\n');
  const startIndex = lines.findIndex((line) => headingPattern.test(line.trim()));
  if (startIndex === -1) return [];

  const bullets = [];
  for (let i = startIndex + 1; i < lines.length; i += 1) {
    const line = lines[i];
    if (/^##\s+/.test(line)) break;
    const match = /^[*-]\s+(.+)$/.exec(line);
    if (!match) continue;
    const raw = match[1].trim();
    const boldLead = /^\*\*([^*]+)\*\*/.exec(raw);
    const text = (boldLead ? boldLead[1] : raw).trim().replace(/\s+/g, ' ');
    if (!text || /^smaller changes\.?$/i.test(text)) continue;
    bullets.push(`- ${text}`);
    if (bullets.length >= maxBullets) break;
  }
  return bullets;
}

function cleanCommitSubject(subject) {
  const match = CONVENTIONAL_USER_COMMIT.exec(subject.trim());
  if (!match) return null;
  const scope = match[2]?.trim().toLowerCase();
  if (scope) {
    const scopeTokens = scope.split(/[,/\s]+/).filter(Boolean);
    if (scopeTokens.every((token) => INTERNAL_COMMIT_SCOPES.has(token))) {
      return null;
    }
  }
  let text = match[3].trim();
  // Strip trailing PR numbers and internal tracking tags (e.g. (#487), (Wave C-8), (MOI-123)).
  while (true) {
    const next = text
      .replace(/\s*\(#\d+(?:\/#\d+)*\)\s*$/, '')
      .replace(/\s*\((?:Wave|MOI|VOIC|plan)\b[^)]*\)\s*$/i, '')
      .trim();
    if (next === text) break;
    text = next;
  }
  text = text.replace(/\s+/g, ' ').trim();
  if (!text) return null;
  // Capitalize a plain lowercase leading word while preserving brand/OS casing (e.g. macOS, iOS).
  if (/^[a-z]+(?:\s|$)/.test(text)) {
    text = text[0].toUpperCase() + text.slice(1);
  }
  return text;
}

export function extractBetaCommitHighlights(
  { cwd = process.cwd(), baseRef = 'HEAD', currentTag = '', maxBullets = MAX_HIGHLIGHTS, run = spawnSync } = {},
) {
  const tagsResult = run('git', ['tag', '--merged', baseRef], { cwd, encoding: 'utf8' });
  if (tagsResult.status !== 0) return [];
  const releaseTags = tagsResult.stdout
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((tag) => tag && tag !== currentTag && RELEASE_TAG_PATTERN.test(tag))
    .sort(compareReleaseTagsDesc);
  const previousTag = releaseTags[0];
  if (!previousTag) return [];

  const logResult = run(
    'git',
    ['log', `${previousTag}..${baseRef}`, '--no-merges', '--format=%s'],
    { cwd, encoding: 'utf8' },
  );
  if (logResult.status !== 0) return [];

  const seen = new Set();
  const bullets = [];
  for (const subject of logResult.stdout.split(/\r?\n/)) {
    const cleaned = cleanCommitSubject(subject);
    if (!cleaned) continue;
    const key = cleaned.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    bullets.push(`- ${cleaned}`);
    if (bullets.length >= maxBullets) break;
  }
  return bullets;
}

export function resolveUpdaterNotes({
  channel,
  version,
  tag,
  explicitNotes = '',
  root = process.cwd(),
  baseRef = 'HEAD',
  run = spawnSync,
}) {
  if (!CHANNELS.has(channel)) throw new Error(`Unsupported release channel: ${channel}`);
  const normalizedExplicit = String(explicitNotes ?? '').replace(/\r\n/g, '\n').trim();
  if (normalizedExplicit) {
    if (Buffer.byteLength(normalizedExplicit, 'utf8') > MAX_NOTES_BYTES) {
      throw new Error(`Updater notes exceed ${MAX_NOTES_BYTES} bytes.`);
    }
    return normalizedExplicit;
  }

  if (channel === 'stable') {
    const changelogPath = path.join(root, 'CHANGELOG.md');
    if (fs.existsSync(changelogPath)) {
      const bullets = extractChangelogHighlights(fs.readFileSync(changelogPath, 'utf8'), version);
      if (bullets.length > 0) return bullets.join('\n');
    }
  } else {
    const bullets = extractBetaCommitHighlights({
      cwd: root,
      baseRef,
      currentTag: tag,
      run,
    });
    if (bullets.length > 0) return bullets.join('\n');
  }

  return `See the release notes for ${tag}`;
}

function appendOutput(name, value) {
  if (!process.env.GITHUB_OUTPUT) return;
  fs.appendFileSync(process.env.GITHUB_OUTPUT, `${name}=${value}\n`);
}

function currentPackageVersion(root) {
  const packageJson = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8'));
  return packageJson.version;
}

export function runCli(args, root = process.cwd()) {
  const [command, ...commandArgs] = args;

  switch (command) {
    case 'calculate': {
      const [channel, releaseType, betaNumber] = commandArgs;
      const current = currentPackageVersion(root);
      const result = calculateReleaseVersion({ current, channel, releaseType, betaNumber });
      appendOutput('version', result.version);
      appendOutput('tag', result.tag);
      console.log(`::notice::Release: ${current} → ${result.version} (${channel}, ${releaseType})`);
      return;
    }
    case 'check-tag': {
      const [tag] = commandArgs;
      assertRemoteTagAvailable(tag, { cwd: root });
      console.log(`Release tag is available: ${tag}`);
      return;
    }
    case 'apply-version': {
      const [version] = commandArgs;
      applyReleaseVersion(root, version);
      console.log(`Applied release version ${version}`);
      return;
    }
    case 'generate-notes': {
      const [channel, version, tag, baseRef = 'HEAD'] = commandArgs;
      const notes = resolveUpdaterNotes({
        channel,
        version,
        tag,
        explicitNotes: process.env.RELEASE_NOTES_INPUT ?? '',
        root,
        baseRef,
      });
      process.stdout.write(`${notes}\n`);
      return;
    }
    default:
      throw new Error(`Unknown release-tool command: ${command ?? '(missing)'}`);
  }
}

const isEntrypoint = process.argv[1] && fileURLToPath(import.meta.url) === path.resolve(process.argv[1]);
if (isEntrypoint) {
  try {
    runCli(process.argv.slice(2));
  } catch (error) {
    console.error(`::error::${error instanceof Error ? error.message : String(error)}`);
    process.exitCode = 1;
  }
}
