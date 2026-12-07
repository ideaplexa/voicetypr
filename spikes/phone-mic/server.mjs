// Throwaway spike (VOIC-29): phone browser mic -> WebRTC -> this Mac.
// Plays three roles that the shippable version splits up:
//   1. /relay/*      the signalling relay api.voicetypr.com would host (sees ciphertext only)
//   2. /m            the static phone page voicetypr.com would host
//   3. / + /transcribe  the desktop end (the Tauri webview + Rust in the real app)
import http from "node:http";
import { readFileSync } from "node:fs";
import { spawn } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const args = new Map(process.argv.slice(2).map((a) => { const [k, v] = a.replace(/^--/, "").split("="); return [k, v ?? "1"]; }));
const PORT = Number(args.get("port") ?? 8787);
const PUBLIC = args.get("public") ?? "";
const TYPE = args.has("type");
const MODEL = args.get("model") ?? "base.en";
const CACHE = args.get("cache") ?? "/Volumes/1tb-drive/developer/oss/.voic29-whisper";

const file = (n) => readFileSync(join(here, n));
const isLocal = (req) => /^(localhost|127\.0\.0\.1)(:\d+)?$/.test(req.headers.host ?? "") && !req.headers["cf-connecting-ip"];

// ---- relay: two opaque slots per room, long-poll reads, 2 minute TTL ----
const rooms = new Map();
const waiters = new Map();
const ROOM_RE = /^\/relay\/([A-Za-z0-9_-]{22})\/(offer|answer)$/;
setInterval(() => { const now = Date.now(); for (const [k, v] of rooms) if (now - v.at > 120_000) rooms.delete(k); }, 10_000).unref();

function relay(req, res, room, slot) {
  const key = room + "/" + slot;
  if (req.method === "POST") {
    let body = ""; let size = 0;
    req.on("data", (c) => { size += c.length; if (size > 16_384) req.destroy(); else body += c; });
    req.on("end", () => {
      rooms.set(key, { body, at: Date.now() });
      for (const w of waiters.get(key) ?? []) w(body);
      waiters.delete(key);
      res.writeHead(204).end();
    });
    return;
  }
  const hit = rooms.get(key);
  if (hit) { rooms.delete(key); return res.writeHead(200, { "content-type": "application/json" }).end(hit.body); }
  const t = setTimeout(() => { done = true; res.writeHead(204).end(); }, 25_000);
  let done = false;
  const list = waiters.get(key) ?? []; waiters.set(key, list);
  list.push((body) => { if (done) return; done = true; clearTimeout(t); rooms.delete(key); res.writeHead(200, { "content-type": "application/json" }).end(body); });
}

// ---- desktop end: persistent whisper worker ----
let worker; let pending = []; let buf = "";
function startWorker() {
  worker = spawn("python3", [join(here, "transcribe.py"), MODEL, CACHE], { stdio: ["pipe", "pipe", "inherit"] });
  worker.stdout.on("data", (d) => {
    buf += d; let i;
    while ((i = buf.indexOf("\n")) >= 0) { const line = buf.slice(0, i); buf = buf.slice(i + 1); const p = pending.shift(); if (p) p(JSON.parse(line)); }
  });
}
function transcribe(pcm) {
  return new Promise((resolve) => { pending.push(resolve); worker.stdin.write(pcm.length + "\n"); worker.stdin.write(pcm); });
}
function typeAtCursor(text) {
  const s = text.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
  spawn("osascript", ["-e", 'tell application "System Events" to keystroke "' + s + '"'], { stdio: "ignore" });
}

const server = http.createServer((req, res) => {
  const url = new URL(req.url, "http://x");
  const m = ROOM_RE.exec(url.pathname);
  if (m) return relay(req, res, m[1], m[2]);
  if (url.pathname === "/m") return res.writeHead(200, { "content-type": "text/html", "cache-control": "no-store" }).end(file("phone.html"));
  if (!isLocal(req)) return res.writeHead(404).end();
  if (url.pathname === "/") return res.writeHead(200, { "content-type": "text/html" }).end(file("desk.html").toString().replace("__PUBLIC__", PUBLIC));
  if (url.pathname === "/vendor/qrcode.js") return res.writeHead(200, { "content-type": "text/javascript" }).end(file("node_modules/qrcode-generator/qrcode.js"));
  if (url.pathname === "/transcribe" && req.method === "POST") {
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", async () => {
      const pcm = Buffer.concat(chunks);
      const r = await transcribe(pcm);
      if (TYPE && r.text) typeAtCursor(r.text.trim());
      res.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(r));
    });
    return;
  }
  res.writeHead(404).end();
});

startWorker();
server.listen(PORT, "127.0.0.1", () => console.log("desk: http://localhost:" + PORT + "/  public phone origin: " + (PUBLIC || "(none: pass --public=https://...)") + (TYPE ? "  [types at cursor]" : "")));
