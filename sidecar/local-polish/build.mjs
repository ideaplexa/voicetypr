import { spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, mkdirSync, readFileSync, writeFileSync, appendFileSync, rmSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { verify } from './verify.mjs';
import { archiveUrl, checkPackaging, sha256, verifyArchive } from './contracts.mjs';
import { buildIdentity, verifyCachedBytes } from './cache.mjs';

const root = dirname(fileURLToPath(import.meta.url));
const pin = JSON.parse(readFileSync(join(root, 'source.json'), 'utf8'));
checkPackaging();
archiveUrl(pin);
const mac = process.platform === 'darwin' && process.arch === 'arm64';
const windows = process.platform === 'win32' && process.arch === 'x64';
if (!mac && !windows) throw new Error('Supported targets: native macOS arm64 and Windows x64 only');
const target = mac ? 'aarch64-apple-darwin' : 'x86_64-pc-windows-msvc';
const scratch = resolve(process.env.LOCAL_POLISH_SCRATCH || join(root, '.build'));
const source = join(scratch, 'source');
const build = join(scratch, 'build');
const dist = join(root, 'dist');
const binary = join(dist, `local-polish-sidecar-${target}${windows ? '.exe' : ''}`);
const identity = buildIdentity();
if (process.argv.includes('--cached')) {
  const info = JSON.parse(readFileSync(join(dist, 'build-info.json'), 'utf8'));
  verifyCachedBytes(readFileSync(binary), info, identity, target);
  verify(binary);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY,
    '\nLocal Polish: exact native-CI cache hit; binary SHA-256 and runtime/platform checks passed. Not release provenance.\n');
  process.exit(0);
}
const started = performance.now();
function run(command, args, cwd) {
  const result = spawnSync(command, args, { cwd, stdio: 'inherit' });
  if (result.error || result.status !== 0) throw new Error(`${command} failed (${result.status})`);
}
mkdirSync(scratch, { recursive: true });
const response = await fetch(archiveUrl(pin), { signal: AbortSignal.timeout(120000) });
if (!response.ok) throw new Error(`Local Polish archive download failed (${response.status})`);
const archive = Buffer.from(await response.arrayBuffer());
verifyArchive(archive, pin);
const archivePath = join(scratch, 'source.tar.gz');
writeFileSync(archivePath, archive);
rmSync(source, { recursive: true, force: true });
rmSync(build, { recursive: true, force: true });
mkdirSync(source, { recursive: true });
run('tar', ['-xzf', 'source.tar.gz', '-C', 'source', '--strip-components=1'], scratch);
rmSync(archivePath);
const args = ['-S', source, '-B', build, '-C', join(root, 'options.cmake'),
  '-DCMAKE_BUILD_TYPE=Release', `-DLLAMA_BUILD_NUMBER=${pin.buildNumber}`,
  `-DLLAMA_BUILD_COMMIT=${pin.commit}`, `-DGGML_METAL=${mac ? 'ON' : 'OFF'}`,
  `-DGGML_ACCELERATE=${mac ? 'ON' : 'OFF'}`];
if (mac) {
  copyFileSync(join(root, 'parent-watch.cpp'), join(source, 'tools', 'server', 'voicetypr-parent-watch.cpp'));
  appendFileSync(join(source, 'tools', 'server', 'CMakeLists.txt'),
    '\ntarget_sources(llama-server PRIVATE voicetypr-parent-watch.cpp)\n');
  args.push('-G', 'Unix Makefiles', '-DCMAKE_OSX_ARCHITECTURES=arm64',
    '-DCMAKE_OSX_DEPLOYMENT_TARGET=14.0', '-DGGML_METAL_MACOSX_VERSION_MIN=14.0',
    '-DGGML_METAL_EMBED_LIBRARY=ON');
} else args.push('-G', 'Visual Studio 17 2022', '-A', 'x64');
const buildJobs = Math.max(2, Number(process.env.LOCAL_POLISH_BUILD_JOBS) || availableParallelism());
run('cmake', args);
run('cmake', ['--build', build, '--config', 'Release', '--target', 'llama-server', '--parallel', String(buildJobs)]);
mkdirSync(dist, { recursive: true });
copyFileSync(join(build, 'bin', ...(windows ? ['Release', 'llama-server.exe'] : ['llama-server'])), binary);
if (mac) chmodSync(binary, 0o755);
verify(binary, build);
const minutes = (performance.now() - started) / 60000;
writeFileSync(join(dist, 'build-info.json'), JSON.stringify({ ...pin, target, minutes, identity,
  binarySha256: sha256(readFileSync(binary)) }, null, 2) + '\n');
if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY,
  `\n### Local Polish sidecar (${target})\n- Source: ${pin.tag}, ${pin.commit}; archive SHA-256: ${pin.archiveSha256}\n- Fetch + configure + build + binary checks: ${minutes.toFixed(2)} minutes (fresh build).\n- No model weights included. No before/after CI-time baseline is available.\n`);
