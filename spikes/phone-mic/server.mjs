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
const PORT = Number(args.get("port") ?? 8787); // public: relay + phone page (the tunnel points here)
const DESK_PORT = PORT + 1; // private: desktop page + /transcribe, never tunnelled
const PUBLIC = args.get("public") ?? "";
const TYPE = args.has("type");
const MODEL = args.get("model") ?? "base.en";
const CACHE = args.get("cache") ?? "/Volumes/1tb-drive/developer/oss/.voic29-whisper";

const file = (n) => readFileSync(join(here, n));

// ---- relay: two opaque slots per room, long-poll reads, 2 minute TTL ----
const rooms = new Map();
const waiters = new Map();
const ROOM_RE = /^\/relay\/([A-Za-z0-9_-]{22})\/(offer|answer)$/;
setInterval(() => { const now = Date.now(); for (const [k, v] of rooms) if (now - v.at > 120_000) rooms.delete(k); }, 10_000).unref();

function relay(req, res, room, slot) {
  const key = room + "/" + slot;
  if (req.method === "POST") {
    if (rooms.size > 1000) return res.writeHead(503).end();
    let body = ""; let size = 0;
    req.on("data", (c) => { size += c.length; if (size > 16_384) req.destroy(); else body += c; });
    req.on("end", () => {
      const w = waiters.get(key);
      if (w) { waiters.delete(key); w(body); } else rooms.set(key, { body, at: Date.now() });
      res.writeHead(204).end();
    });
    return;
  }
  const hit = rooms.get(key);
  if (hit) { rooms.delete(key); return res.writeHead(200, { "content-type": "application/json" }).end(hit.body); }
  if (waiters.has(key) || waiters.size > 1000) return res.writeHead(409).end();
  const finish = (status, body) => { clearTimeout(t); if (waiters.get(key) === deliver) waiters.delete(key); res.writeHead(status, body ? { "content-type": "application/json" } : {}).end(body); };
  const deliver = (body) => finish(200, body);
  const t = setTimeout(() => finish(204), 25_000);
  res.on("close", () => { clearTimeout(t); if (waiters.get(key) === deliver) waiters.delete(key); });
  waiters.set(key, deliver);
}

// ---- desktop end: persistent whisper worker ----
let worker; let pending = []; let buf = "";
function startWorker() {
  pending = []; buf = "";
  worker = spawn("python3", [join(here, "transcribe.py"), MODEL, CACHE], { stdio: ["pipe", "pipe", "inherit"] });
  worker.stdout.on("data", (d) => {
    buf += d; let i;
    while ((i = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, i); buf = buf.slice(i + 1); const p = pending.shift();
      try { p?.(JSON.parse(line)); } catch { p?.({ error: "engine output unreadable" }); }
    }
  });
  worker.stdin.on("error", () => {});
  worker.on("exit", () => { for (const p of pending) p({ error: "engine stopped" }); console.log("engine stopped, restarting"); setTimeout(startWorker, 1000); });
}
function transcribe(pcm) {
  return new Promise((resolve) => { pending.push(resolve); worker.stdin.write(pcm.length + "\n"); worker.stdin.write(pcm); });
}
function typeAtCursor(text) {
  const s = text.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
  spawn("osascript", ["-e", 'tell application "System Events" to keystroke "' + s + '"'], { stdio: "ignore" });
}

const CORS = { "access-control-allow-origin": "*" };
const publicServer = http.createServer((req, res) => {
  const url = new URL(req.url, "http://x");
  const m = ROOM_RE.exec(url.pathname);
  if (m) { for (const [k, v] of Object.entries(CORS)) res.setHeader(k, v); return relay(req, res, m[1], m[2]); }
  if (url.pathname === "/m") return res.writeHead(200, { "content-type": "text/html", "cache-control": "no-store", "referrer-policy": "no-referrer" }).end(file("phone.html"));
  res.writeHead(404).end();
});

const MAX_PCM = 16000 * 4 * 120;
const deskServer = http.createServer((req, res) => {
  const url = new URL(req.url, "http://x");
  if (!/^(localhost|127\.0\.0\.1):\d+$/.test(req.headers.host ?? "")) return res.writeHead(403).end();
  if (url.pathname === "/") return res.writeHead(200, { "content-type": "text/html" }).end(file("desk.html").toString().replace("__PUBLIC__", PUBLIC || "http://localhost:" + PORT));
  if (url.pathname === "/vendor/qrcode.js") return res.writeHead(200, { "content-type": "text/javascript" }).end(file("node_modules/qrcode-generator/qrcode.js"));
  if (url.pathname === "/transcribe" && req.method === "POST") {
    if (req.headers.origin !== "http://localhost:" + DESK_PORT || pending.length > 2) return res.writeHead(403).end();
    const chunks = []; let size = 0;
    req.on("data", (c) => { size += c.length; if (size > MAX_PCM) req.destroy(); else chunks.push(c); });
    req.on("end", async () => {
      const pcm = Buffer.concat(chunks);
      if (pcm.length % 4) return res.writeHead(400).end();
      const r = await transcribe(pcm);
      if (TYPE && r.text) typeAtCursor(r.text.trim());
      res.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(r));
    });
    return;
  }
  res.writeHead(404).end();
});

startWorker();
publicServer.listen(PORT, "127.0.0.1");
deskServer.listen(DESK_PORT, "127.0.0.1", () => console.log("desk: http://localhost:" + DESK_PORT + "/  phone origin: " + (PUBLIC || "http://localhost:" + PORT) + (TYPE ? "  [types at cursor]" : "")));
