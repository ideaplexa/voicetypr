// CI smoke (MOI-1674): invokes the deepest IPC command chain on the built
// Windows exe through the WebView2 DevTools protocol and checks the app
// survives it. island_quick_set with an unknown kind is rejected by its own
// validation, so it changes nothing, but Tauri still builds its 2.2 MB call
// chain on the main thread. The same exe with its stack reserve patched back to
// the 1 MiB default is run too, and its outcome is printed for comparison.
// Prints command names, outcomes and exit codes only. WebView2 150+ ignores the
// debug-port variable in an elevated host, so CI also sets the WebView2
// AdditionalBrowserArguments policy (ports 9229 and 9230) and, when gsudo is
// available, runs this at medium integrity.
//
// Usage: node scripts/windows-ipc-stack-smoke.mjs <voicetypr.exe>
import { spawn } from 'node:child_process';
import { copyFileSync, openSync, readSync, writeSync, closeSync, rmSync } from 'node:fs';
import { dirname, join } from 'node:path';

const exe = process.argv[2];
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

async function pageTarget(port, deadline, exited) {
  while (Date.now() < deadline && !exited()) {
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
    const timer = setTimeout(() => { ws.close(); resolve('timeout'); }, timeoutMs);
    ws.onopen = () => ws.send(JSON.stringify({ id: 1, method: 'Runtime.evaluate', params: { expression, awaitPromise: true, returnByValue: true } }));
    ws.onmessage = (event) => {
      const message = JSON.parse(event.data);
      if (message.id !== 1) return;
      clearTimeout(timer); ws.close();
      resolve(message.result?.result?.value ?? 'no-value');
    };
    ws.onerror = () => { clearTimeout(timer); resolve('connection-lost'); };
    ws.onclose = () => { clearTimeout(timer); resolve('connection-lost'); };
  });
}

const call = (command, args) => `window.__TAURI_INTERNALS__.invoke(${JSON.stringify(command)}, ${JSON.stringify(args)}).then(() => 'resolved', () => 'rejected')`;

async function run(label, path, port) {
  let exitCode = null;
  let failedToStart = false;
  const app = spawn(path, [], {
    stdio: 'ignore',
    env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}` },
  });
  const exited = new Promise((resolve) => {
    app.on('exit', (code) => { exitCode = code ?? -1; resolve(); });
    app.on('error', () => { failedToStart = true; exitCode = -1; resolve(); });
  });
  try {
    const target = await pageTarget(port, Date.now() + 90_000, () => exitCode !== null);
    if (!target) return { label, ready: false, failedToStart, exitCode };
    const baseline = await evaluate(target, call('get_settings', {}), 20_000);
    const deep = await evaluate(target, call('island_quick_set', { kind: 'none', id: 'none' }), 20_000);
    await Promise.race([exited, sleep(3_000)]);
    return { label, ready: true, baseline, deep, exitCode };
  } finally {
    if (exitCode === null) { app.kill(); await Promise.race([exited, sleep(10_000)]); }
    await sleep(2_000);
  }
}

const hex = (code) => (code === null ? 'running' : `0x${(code >>> 0).toString(16).toUpperCase()}`);
const report = (r) => console.log(r.ready
  ? `${r.label}: get_settings ${r.baseline}, island_quick_set ${r.deep}, process ${hex(r.exitCode)}`
  : `${r.label}: ${r.failedToStart ? 'could not start' : 'no WebView2 debug target'}, process ${hex(r.exitCode)}`);

const fixed = await run('as built', exe, 9229);
report(fixed);
if (!fixed.ready && fixed.exitCode === null) {
  console.log('::warning::IPC stack smoke SKIPPED-INFRA: no WebView2 debug target, so no IPC command was sent');
  process.exit(0);
}
if (!fixed.ready) {
  console.log('FAIL: the built exe exited before any IPC command was sent');
  process.exit(1);
}
const copy = withReserve(exe, 1024 * 1024);
let control;
try {
  control = await run('same exe, 1 MiB reserve', copy, 9230);
  report(control);
} finally {
  rmSync(copy, { force: true });
}
if (control.ready && control.exitCode === null) {
  console.log('::warning::the 1 MiB control survived island_quick_set, so this run did not show the overflow');
}
if (fixed.baseline !== 'resolved' || fixed.deep !== 'rejected' || fixed.exitCode !== null) {
  console.log('FAIL: the built exe did not answer both commands and stay running');
  process.exit(1);
}
console.log('PASS: the built exe survives the deepest IPC command chain');
