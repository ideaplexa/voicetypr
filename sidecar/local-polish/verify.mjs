import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = dirname(fileURLToPath(import.meta.url));
const pin = JSON.parse(readFileSync(join(root, 'source.json'), 'utf8'));
function output(command, args) {
  const result = spawnSync(command, args, { encoding: 'utf8', timeout: 60000, maxBuffer: 128 * 1024 * 1024 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, `${command} failed`);
  return result.stdout + result.stderr;
}

export function verify(binary, build) {
  binary = resolve(binary);
  const windows = process.platform === 'win32';
  const version = output(binary, ['--version']);
  assert.ok(version.includes(String(pin.buildNumber)) && version.includes(pin.commit), 'Unexpected sidecar version');
  const help = output(binary, ['--help']);
  const flags = ['--host', '--port', '--api-key-file', '--offline', '--no-webui', '--no-slots',
    '--no-context-shift', '--alias', '--log-verbosity', '--log-colors', '--no-log-prefix',
    '--parallel', '--model', '--ctx-size', '--threads', '--threads-batch', '--gpu-layers',
    ...(windows ? ['--device', '--no-kv-offload', '--no-op-offload'] : [])];
  for (const flag of flags) assert.ok(help.includes(flag), `Missing runtime flag: ${flag}`);
  const scratch = mkdtempSync(join(tmpdir(), 'local-polish-argv-'));
  try {
    const key = join(scratch, 'key');
    writeFileSync(key, 'ci-not-a-secret\n', { mode: 0o600 });
    const env = windows ? { SystemRoot: process.env.SystemRoot } : {};
    if (windows) assert.ok(env.SystemRoot, 'Missing Windows system root');
    const probe = spawnSync(binary, ['--host', '127.0.0.1', '--port', '0', '--api-key-file', key,
      '--offline', '--no-webui', '--no-slots', '--no-context-shift', '--alias', 'r3',
      '--log-verbosity', '3', '--log-colors', 'off', '--no-log-prefix', '--parallel', '1',
      '--model', join(scratch, 'absent.gguf'), '--ctx-size', '2048', '--threads', '4',
      '--threads-batch', '4', '--gpu-layers', windows ? '0' : 'all',
      ...(windows ? ['--device', 'none', '--no-kv-offload', '--no-op-offload'] : [])],
    { env, encoding: 'utf8', timeout: 30000, maxBuffer: 1024 * 1024 });
    assert.ifError(probe.error);
    assert.notEqual(probe.status, 0, 'Missing model unexpectedly loaded');
    assert.match(probe.stderr, /failed to load model/, 'Runtime argv did not reach model loading');
    assert.doesNotMatch(probe.stderr, /invalid argument|unknown argument|unrecognized option/i);
    if (!windows) {
      const fifo = join(scratch, 'blocked-key');
      output('mkfifo', [fifo]);
      const orphan = spawnSync(binary, ['--api-key-file', fifo], {
        env: { VOICETYPR_LOCAL_POLISH_PARENT_PIPE: '1' },
        stdio: ['ignore', 'ignore', 'pipe'], timeout: 5000,
      });
      assert.ifError(orphan.error);
      assert.equal(orphan.status, 0, 'Parent pipe EOF did not stop the blocked helper');
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
  if (process.platform === 'darwin') {
    assert.equal(output('lipo', ['-archs', binary]).trim(), 'arm64');
    assert.match(output('otool', ['-l', binary]), /minos 14\.0/);
    const dependencies = output('otool', ['-L', binary]).split('\n').slice(1).filter((line) => line.trim());
    assert.ok(dependencies.length > 0);
    for (const line of dependencies) assert.match(line.trim(), /^(\/usr\/lib\/|\/System\/Library\/Frameworks\/)/,
      'Sidecar has a non-system dynamic dependency');
  } else if (process.platform === 'win32') {
    const llvm = join(process.env.ProgramFiles || 'C:\\Program Files', 'LLVM', 'bin');
    const imports = output(join(llvm, 'llvm-readobj.exe'), ['--file-headers', '--coff-imports', binary]);
    assert.match(imports, /IMAGE_FILE_MACHINE_AMD64/);
    const dlls = [...imports.matchAll(/^\s*Name: (\S+\.dll)\s*$/gmi)].map((match) => match[1]);
    assert.ok(dlls.length > 0, 'No PE imports found');
    for (const dll of dlls) assert.match(dll,
      /^(kernel32|advapi32|ws2_32|mswsock|iphlpapi|user32|shell32|ole32|bcrypt|crypt32|ntdll|secur32|winmm|shlwapi)\.dll$/i,
      'Sidecar imports a non-system runtime DLL');
    const instructions = output(join(llvm, 'llvm-objdump.exe'), ['-d', '--no-show-raw-insn', binary]);
    assert.match(instructions, /[0-9a-f]+:/i, 'No instructions disassembled');
    assert.doesNotMatch(instructions, /%zmm\d+|%k[0-7]\b/, 'Unexpected AVX-512 instructions');
  } else {
    throw new Error('Binary verification requires macOS arm64 or Windows x64');
  }
  if (build) {
    const cache = readFileSync(join(build, 'CMakeCache.txt'), 'utf8').replace(/\r\n/g, '\n');
    const options = readFileSync(join(root, 'options.cmake'), 'utf8');
    for (const match of options.matchAll(/set\((\w+) (\w+) CACHE (BOOL|STRING)/g)) {
      assert.ok(cache.includes(`${match[1]}:${match[3]}=${match[2]}\n`), `Wrong build option: ${match[1]}`);
    }
    assert.match(cache, new RegExp(`^LLAMA_BUILD_COMMIT:[^=]+=${pin.commit}$`, 'm'));
    if (process.platform === 'darwin') {
      for (const [name, value] of [['GGML_METAL', 'ON'], ['GGML_METAL_EMBED_LIBRARY', 'ON'], ['CMAKE_OSX_ARCHITECTURES', 'arm64']]) {
        assert.match(cache, new RegExp(`^${name}:[^=]+=${value}$`, 'm'), `Missing build property: ${name}`);
      }
    } else {
      const project = readFileSync(join(build, 'ggml', 'src', 'ggml-cpu.vcxproj'), 'utf8');
      const release = project.match(/<ItemDefinitionGroup Condition="[^"\n]*'Release\|x64'">([\s\S]*?)<\/ItemDefinitionGroup>/)?.[1];
      assert.ok(release, 'Release x64 project definition missing');
      assert.match(release, /<RuntimeLibrary>MultiThreaded<\/RuntimeLibrary>/);
      assert.match(release, /<Optimization>MaxSpeed<\/Optimization>/);
      assert.match(release, /<EnableEnhancedInstructionSet>AdvancedVectorExtensions2<\/EnableEnhancedInstructionSet>/);
    }
  }
  console.log('Local Polish sidecar: pinned version, runtime argv, architecture and system-only dependencies verified (no model inference).');
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  assert.ok(process.argv[2], 'Usage: node verify.mjs <binary> [cmake-build-dir]');
  verify(process.argv[2], process.argv[3]);
}
