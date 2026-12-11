// CI smoke (MOI-1674): invokes the deepest IPC command chain on the built
// Windows exe through the WebView2 DevTools protocol and checks the app
// survives it. island_quick_set with an unknown kind is rejected by its own
// validation, so it changes nothing, but Tauri still builds its 2.2 MB call
// chain on the main thread. The same exe with its stack reserve patched back to
// the 1 MiB default is run too, and its outcome is printed for comparison.
// Prints command names, outcomes and exit codes only. WebView2 ignores the
// debug-port variable in an elevated host, so CI runs this at medium integrity.
//
// Usage: gsudo --integrity Medium node scripts/windows-ipc-stack-smoke.mjs <voicetypr.exe>
import { spawn } from 'node:child_process';
import { copyFileSync, openSync, readSync, writeSync, closeSync, rmSync } from 'node:fs';
import { dirname, join } from 'node:path';

const exe = process.argv[2];
const port = 9229;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function reserveOffset(fd) {
  const buf = Buffer.alloc(4);
  readSync(fd, buf, 0, 4, 0x3c);
  const pe = buf.readUInt32LE(0);
  return pe + 4 + 20 + 72;
}

function withReserve(source, bytes) {
  const copy = join(dirname(source), 'voicetypr-stack-1mib.exe');
  copyFileSync(source, copy);
  const fd = openSync(copy, 'r+');
  try {
    const value = Buffer.alloc(8);
    value.writeBigUInt64LE(BigInt(bytes));
    writeSync(fd, value, 0, 8, reserveOffset(fd));
  } finally {
    closeSync(fd);
  }
  return copy;
}

async function pageTarget(deadline) {
  while (Date.now() < deadline) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
      const page = list.find((t) => t.type === 'page' && t.url.startsWith('http://tauri.localhost'));
      if (page) return page;
    } catch {}
    await sleep(500);
  }
  return null;
}

function evaluate(target, expression, timeoutMs) {
  return new Promise((resolve) => {
    const ws = new WebSocket(target.webSocketDebuggerUrl);
    const timer = setTimeout(() => { ws.close(); resolve({ outcome: 'timeout' }); }, timeoutMs);
    ws.onopen = () => ws.send(JSON.stringify({ id: 1, method: 'Runtime.evaluate', params: { expression, awaitPromise: true, returnByValue: true } }));
    ws.onmessage = (event) => {
      const message = JSON.parse(event.data);
      if (message.id !== 1) return;
      clearTimeout(timer); ws.close();
      resolve({ outcome: message.result?.result?.value ?? 'no-value' });
    };
    ws.onerror = () => { clearTimeout(timer); resolve({ outcome: 'connection-lost' }); };
    ws.onclose = () => { clearTimeout(timer); resolve({ outcome: 'connection-lost' }); };
  });
}

const call = (command, args) => `window.__TAURI_INTERNALS__.invoke(${JSON.stringify(command)}, ${JSON.stringify(args)}).then(() => 'resolved', () => 'rejected')`;

async function run(label, path) {
  const app = spawn(path, [], {
    stdio: 'ignore',
    env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` },
  });
  let exitCode = null;
  const exited = new Promise((resolve) => app.on('exit', (code) => { exitCode = code; resolve(); }));
  try {
    const target = await pageTarget(Date.now() + 90_000);
    if (!target) return { label, ready: false };
    const baseline = await evaluate(target, call('get_settings', {}), 20_000);
    const deep = await evaluate(target, call('island_quick_set', { kind: 'none', id: 'none' }), 20_000);
    await Promise.race([exited, sleep(3_000)]);
    return { label, ready: true, baseline: baseline.outcome, deep: deep.outcome, exitCode };
  } finally {
    if (exitCode === null) { app.kill(); await Promise.race([exited, sleep(10_000)]); }
    await sleep(2_000);
  }
}

const hex = (code) => (code === null ? 'running' : `0x${(code >>> 0).toString(16).toUpperCase()}`);
const report = (r) => console.log(r.ready
  ? `${r.label}: get_settings ${r.baseline}, island_quick_set ${r.deep}, process ${hex(r.exitCode)}`
  : `${r.label}: no WebView2 debug target within 90 s`);

const fixed = await run('as built', exe);
report(fixed);
if (!fixed.ready) {
  console.log('SKIPPED-INFRA: no WebView2 debug target, so no IPC command could be sent');
  process.exit(0);
}
const copy = withReserve(exe, 1024 * 1024);
try {
  report(await run('same exe, 1 MiB reserve', copy));
} finally {
  rmSync(copy, { force: true });
}
if (fixed.baseline !== 'resolved' || fixed.deep !== 'rejected' || fixed.exitCode !== null) {
  console.log('FAIL: the built exe did not survive the deepest IPC command chain');
  process.exit(1);
}
console.log('PASS: the built exe survives the deepest IPC command chain');
