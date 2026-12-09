import { spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync, appendFileSync } from 'node:fs';
import { join, resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { verify } from './verify.mjs';

const root = dirname(fileURLToPath(import.meta.url));
const pin = JSON.parse(readFileSync(join(root, 'source.json'), 'utf8'));
const mac = process.platform === 'darwin' && process.arch === 'arm64';
const windows = process.platform === 'win32' && process.arch === 'x64';
if (!mac && !windows) throw new Error('Supported targets: native macOS arm64 and Windows x64 only');
const target = mac ? 'aarch64-apple-darwin' : 'x86_64-pc-windows-msvc';
const scratch = resolve(process.env.LOCAL_POLISH_SCRATCH || join(root, '.build'));
const source = join(scratch, 'source');
const build = join(scratch, 'build');
const dist = join(root, 'dist');
const started = performance.now();
function run(command, args, capture = false) {
  const result = spawnSync(command, args, { stdio: capture ? 'pipe' : 'inherit', encoding: 'utf8' });
  if (result.error || result.status !== 0) throw new Error(`${command} failed (${result.status})`);
  return result.stdout?.trim();
}
mkdirSync(scratch, { recursive: true });
if (!existsSync(join(source, '.git'))) run('git', ['init', source]);
run('git', ['-C', source, 'fetch', '--depth', '1', pin.repository, pin.commit]);
run('git', ['-C', source, 'checkout', '--detach', pin.commit]);
if (run('git', ['-C', source, 'rev-parse', 'HEAD'], true) !== pin.commit ||
    run('git', ['-C', source, 'status', '--porcelain', '--untracked-files=all'], true)) {
  throw new Error('Sidecar source must be the clean pinned commit');
}
const args = ['-S', source, '-B', build, '-C', join(root, 'options.cmake'),
  '-DCMAKE_BUILD_TYPE=Release', `-DLLAMA_BUILD_NUMBER=${pin.buildNumber}`,
  `-DLLAMA_BUILD_COMMIT=${pin.commit}`, `-DGGML_METAL=${mac ? 'ON' : 'OFF'}`,
  `-DGGML_ACCELERATE=${mac ? 'ON' : 'OFF'}`];
if (mac) args.push('-G', 'Unix Makefiles', '-DCMAKE_OSX_ARCHITECTURES=arm64',
  '-DCMAKE_OSX_DEPLOYMENT_TARGET=14.0', '-DGGML_METAL_MACOSX_VERSION_MIN=14.0',
  '-DGGML_METAL_EMBED_LIBRARY=ON');
else args.push('-G', 'Visual Studio 17 2022', '-A', 'x64');
run('cmake', args);
run('cmake', ['--build', build, '--config', 'Release', '--target', 'llama-server', '--parallel', '2']);
mkdirSync(dist, { recursive: true });
const binary = join(dist, `local-polish-sidecar-${target}${windows ? '.exe' : ''}`);
copyFileSync(join(build, 'bin', ...(windows ? ['Release', 'llama-server.exe'] : ['llama-server'])), binary);
if (mac) chmodSync(binary, 0o755);
verify(binary, build);
const minutes = (performance.now() - started) / 60000;
writeFileSync(join(dist, 'build-info.json'), JSON.stringify({ ...pin, target, minutes }, null, 2) + '\n');
if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY,
  `\n### Local Polish sidecar (${target})\n- Source: ${pin.tag}, ${pin.commit}\n- Fetch + configure + build + binary checks: ${minutes.toFixed(2)} minutes (no sidecar build cache).\n- No model weights included. No before/after CI-time baseline is available.\n`);
