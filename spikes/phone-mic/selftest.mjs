// Throwaway spike (VOIC-29) self-test: two headless Chrome instances on this Mac,
// one as the desktop end and one as "the phone" (fake mic = a real-speech WAV file).
// usage: node selftest.mjs <speech.wav> <seconds per utterance> [utterances] [phone-origin-override]
import { spawn } from "node:child_process";
import { mkdirSync } from "node:fs";

const [wav, secs = "20", reps = "1", originOverride] = process.argv.slice(2);
const CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const PROFILE = "/Volumes/1tb-drive/developer/oss/.voic29-chrome";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function chrome(name, port, url, extra) {
  mkdirSync(PROFILE + "/" + name, { recursive: true });
  const p = spawn(CHROME, ["--headless=new", "--remote-debugging-port=" + port, "--user-data-dir=" + PROFILE + "/" + name,
    "--no-first-run", ...extra, url], { stdio: "ignore" });
  console.log(name + " chrome pid " + p.pid);
  return p;
}
async function page(port) {
  for (let i = 0; i < 50; i++) { try { const l = await (await fetch("http://127.0.0.1:" + port + "/json")).json(); const pg = l.find((x) => x.type === "page"); if (pg) return pg.webSocketDebuggerUrl; } catch {} await sleep(200); }
  throw new Error("no page on " + port);
}
async function evaluate(wsUrl, expr) {
  const ws = new WebSocket(wsUrl); await new Promise((r) => (ws.onopen = r));
  const out = await new Promise((r) => { ws.onmessage = (m) => r(JSON.parse(m.data)); ws.send(JSON.stringify({ id: 1, method: "Runtime.evaluate", params: { expression: expr, returnByValue: true, awaitPromise: true, userGesture: true } })); });
  ws.close(); return out.result?.result?.value;
}

const desk = chrome("desk", 9301, "http://localhost:8788/", []);
let phone;
try {
  const dws = await page(9301);
  await evaluate(dws, "new Promise((r) => { const go = () => document.getElementById('go') ? (document.getElementById('go').click(), r()) : setTimeout(go, 100); go(); })");
  let url; for (let i = 0; i < 50 && !url; i++) { url = await evaluate(dws, "window.spike && window.spike.phoneUrl"); await sleep(200); }
  if (originOverride) url = url.replace(/^https?:\/\/[^/]+/, originOverride);
  console.log("phone origin " + new URL(url).origin);
  phone = chrome("phone", 9302, url + "&auto=" + secs + "&reps=" + reps, ["--use-fake-ui-for-media-stream", "--use-fake-device-for-media-stream", "--use-file-for-fake-audio-capture=" + wav, "--disable-features=AudioServiceOutOfProcess,AudioServiceSandbox"]);
  const t0 = Date.now(); let res;
  while (Date.now() - t0 < (Number(secs) + 90) * 1000) {
    res = await evaluate(dws, "JSON.stringify({results: spike.results, path: spike.path, events: spike.events, settings: spike.hello && spike.hello.settings, state: document.getElementById('state').textContent})");
    if (res && JSON.parse(res).results.length >= Number(reps)) break; await sleep(1000);
  }
  const out = JSON.parse(res);
  console.log(JSON.stringify(out, null, 2));
  if (out.results.length < Number(reps) || out.results.some((r) => !r.text || !r.text.trim())) process.exitCode = 1;
} finally { desk.kill(); phone?.kill(); }
