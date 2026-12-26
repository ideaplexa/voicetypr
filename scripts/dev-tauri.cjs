#!/usr/bin/env node
'use strict';
// Cross-platform launcher for the dev-config `tauri dev`.
//
// Before launching it reaps any orphaned Voicetypr dev processes left behind by
// an interrupted previous session: a stale single-instance ghost otherwise makes
// the new launch defer to the invisible orphan and exit 143.
//
// Reaping is path-scoped and macOS/Linux only:
//   * `pkill -f` matches the debug-build command line, so it can never touch an
//     installed build under /Applications (different path).
//   * The [t]/[p] bracket class keeps the regex from matching pkill's own argv.
//   * Windows is skipped on purpose: the orphan/143 hang was only observed on
//     macOS, and there is no safe path-scoped kill there — `taskkill /IM
//     voicetypr.exe` matches by image name only and would also kill a running
//     *installed* voicetypr.exe (the macOS/Linux pkill -f is path-scoped).
const { spawn, spawnSync } = require('node:child_process');
const { startDevLicenseStub } = require('./dev-license-stub.cjs');

const args = process.argv.slice(2);
const useLicenseStub =
  args.includes('--license-stub') || process.env.VOICETYPR_DEV_LICENSE_STUB === '1';

if (process.platform !== 'win32') {
  for (const pattern of ['[t]arget/debug/voicetypr', '[t]arget/debug/parakeet-sidecar']) {
    try {
      spawnSync('pkill', ['-f', pattern], { stdio: 'ignore' });
    } catch {
      // best-effort cleanup; never block the dev launch on it
    }
  }
}

async function main() {
  const env = { ...process.env };
  let stub = null;

  if (useLicenseStub) {
    stub = await startDevLicenseStub();
    env.VOICETYPR_API_URL = stub.baseUrl;
    process.stderr.write(`[tauri:dev] local license stub listening at ${stub.baseUrl}\n`);
  }

  const child = spawn('tauri dev --config src-tauri/tauri.dev.conf.json', {
    stdio: 'inherit',
    shell: true,
    env,
  });

  const forwardSignal = (signal) => {
    if (!child.killed) {
      child.kill(signal);
    }
  };
  process.on('SIGINT', forwardSignal);
  process.on('SIGTERM', forwardSignal);

  child.on('error', async (err) => {
    if (stub) await stub.close();
    console.error('[tauri:dev] failed to launch tauri:', err.message);
    process.exit(1);
  });

  child.on('exit', async (code, signal) => {
    if (stub) await stub.close();
    if (signal) {
      process.kill(process.pid, signal);
      return;
    }
    process.exit(code ?? 0);
  });
}

main().catch((err) => {
  console.error('[tauri:dev] startup failed:', err.message);
  process.exit(1);
});
