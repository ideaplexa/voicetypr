// The hand-correction step for Polish pairs: a page on this machine that
// plays each queued clip, shows what the engine wrote, takes the corrected
// text and records the seconds a person spent on it, so "minutes of a person
// per 100 clips" is measured the first time someone sits down with it.
// Loopback only, behind a random token; corrections go to a file outside
// every Git worktree. Prints counts only.
import { randomBytes } from "node:crypto";
import { appendFileSync, createReadStream, existsSync, mkdirSync, readFileSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { dirname, extname } from "node:path";

export const TASKS = {
  target:
    "Listen, then edit the text into what Polish should give for these words: punctuation, capitals, and a word only where the sentence itself shows it is wrong. If only the audio shows a word is wrong, leave it and tick the box.",
  reference: "Listen, then edit the text into exactly what was said, with punctuation and capitals.",
};

const readJsonl = (path) =>
  existsSync(path)
    ? readFileSync(path, "utf8")
        .split(/\r?\n/)
        .filter(Boolean)
        .map((line) => JSON.parse(line))
    : [];

const median = (values) => {
  const sorted = values.toSorted((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[mid] : (sorted[mid - 1] + sorted[mid]) / 2;
};

// Minutes per 100 clips counts every clip a person handled, skipped ones too,
// since a skip also costs their time.
export function correctionStats(rows) {
  const seconds = rows.map((row) => row.seconds);
  const corrected = rows.filter((row) => !row.skipped);
  return {
    corrected: corrected.length,
    skipped: rows.length - corrected.length,
    median_seconds: corrected.length ? Math.round(median(corrected.map((row) => row.seconds)) * 10) / 10 : null,
    minutes_per_100_clips: rows.length ? Math.round((seconds.reduce((sum, s) => sum + s, 0) / rows.length) * (100 / 6)) / 10 : null,
    audio_only_errors: rows.filter((row) => row.audio_only).length,
  };
}

// One person's pass over one task: a clip counts as done for that pair only,
// so two people, or the reference and the target task, time it separately.
export async function startCorrectionServer({ queue, out, task = "target", who = "someone", port = 0 }) {
  if (!TASKS[task]) throw new Error("task is target or reference");
  mkdirSync(dirname(out), { recursive: true });
  if (existsSync(out) && !statSync(out).isFile()) throw new Error("--out must be a file");
  const items = readJsonl(queue).filter((item) => item.audio_path);
  const token = randomBytes(18).toString("hex");
  const mine = () => readJsonl(out).filter((row) => row.task === task && row.who === who);
  const done = () => new Set(mine().map((row) => row.file));
  const keyOf = (item) => item.file;
  let host = "";
  const json = (res, status, body) => {
    res.writeHead(status, { "content-type": "application/json", "cache-control": "no-store" });
    res.end(JSON.stringify(body));
  };
  const server = createServer((req, res) => {
    const url = new URL(req.url, "http://127.0.0.1");
    // The token, and this exact host, so a page on another site cannot reach
    // the server through a rebound DNS name.
    if (url.searchParams.get("t") !== token || req.headers.host !== host) return json(res, 403, { error: "forbidden" });
    if (req.method === "GET" && url.pathname === "/") {
      res.writeHead(200, { "content-type": "text/html; charset=utf-8", "cache-control": "no-store", "content-security-policy": "default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; media-src 'self'" });
      return res.end(PAGE.replace("__TASK__", JSON.stringify(TASKS[task])));
    }
    if (req.method === "GET" && url.pathname === "/api/next") {
      const seen = done();
      const index = items.findIndex((item) => !seen.has(keyOf(item)));
      const stats = correctionStats(mine());
      if (index < 0) return json(res, 200, { finished: true, total: items.length, stats });
      const item = items[index];
      return json(res, 200, { index, total: items.length, left: items.length - seen.size, language: item.language, class: item.class, text: item.input, stats });
    }
    const audio = url.pathname.match(/^\/audio\/(\d+)$/);
    if (req.method === "GET" && audio) {
      const item = items[Number(audio[1])];
      if (!item || !existsSync(item.audio_path)) return json(res, 404, { error: "no audio" });
      const type = { ".wav": "audio/wav", ".flac": "audio/flac", ".mp3": "audio/mpeg", ".m4a": "audio/mp4", ".ogg": "audio/ogg" }[extname(item.audio_path).toLowerCase()] || "application/octet-stream";
      res.writeHead(200, { "content-type": type, "content-length": statSync(item.audio_path).size, "cache-control": "no-store" });
      return createReadStream(item.audio_path).pipe(res);
    }
    if (req.method === "POST" && url.pathname === "/api/save") {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
        if (body.length > 1 << 16) req.destroy();
      });
      req.on("end", () => {
        let input;
        try {
          input = JSON.parse(body);
        } catch {
          return json(res, 400, { error: "bad request" });
        }
        const item = Number.isInteger(input?.index) ? items[input.index] : undefined;
        const valid = item && Number.isFinite(input.seconds) && input.seconds >= 0 && (input.skipped === true || typeof input.text === "string");
        if (!valid) return json(res, 400, { error: "bad request" });
        if (done().has(keyOf(item))) return json(res, 409, { error: "already saved" });
        const row = { file: item.file, language: item.language, class: item.class, task, who, input: item.input, seconds: Math.round(input.seconds * 10) / 10, plays: Number(input.plays) || 0, skipped: input.skipped === true };
        if (!row.skipped) Object.assign(row, { corrected: input.text.trim(), audio_only: input.audio_only === true });
        try {
          appendFileSync(out, JSON.stringify(row) + "\n");
        } catch (error) {
          return json(res, 500, { error: "could not write the corrections file (" + (error.code || "error") + ")" });
        }
        return json(res, 200, { saved: true });
      });
      return;
    }
    json(res, 404, { error: "not found" });
  });
  return new Promise((resolve) => {
    server.listen(port, "127.0.0.1", () => {
      host = "127.0.0.1:" + server.address().port;
      const url = "http://" + host + "/?t=" + token;
      resolve({ url, token, size: items.length, close: () => new Promise((done) => server.close(done)) });
    });
  });
}

// Seconds count by the clock while the page is visible, from the first action
// on a clip (typing, a click, playing the audio) until 30 seconds after the
// last one or while the audio plays.
const PAGE = String.raw`<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Corrections</title>
<style>
body{font:16px/1.5 -apple-system,system-ui,sans-serif;max-width:46rem;margin:3rem auto;padding:0 1.5rem;color:#1d1d1f;background:#fafaf8}
h1{font-size:1.25rem;margin:0 0 .25rem}p{margin:.25rem 0 1rem;color:#555}
textarea{width:100%;min-height:9rem;font:inherit;padding:.75rem;border:1px solid #c8c8c4;border-radius:8px;box-sizing:border-box}
audio{width:100%;margin:1rem 0}.row{display:flex;gap:.75rem;align-items:center;margin-top:1rem}
button{font:inherit;padding:.5rem 1.1rem;border-radius:8px;border:1px solid #c8c8c4;background:#fff;cursor:pointer}
button.primary{background:#1d1d1f;color:#fff;border-color:#1d1d1f}.meta{font-size:.875rem;color:#777}
</style></head><body>
<h1 id="title">Corrections</h1><p id="task"></p>
<div id="clip"><audio id="audio" controls></audio>
<textarea id="text" spellcheck="true"></textarea>
<label class="row"><input type="checkbox" id="audioOnly"> A word is wrong that only the audio shows</label>
<div class="row"><button class="primary" id="save">Save and next</button><button id="skip">Skip</button><span class="meta" id="meta"></span></div></div>
<script>
const t = new URLSearchParams(location.search).get("t");
document.getElementById("task").textContent = __TASK__;
let current = null, seconds = 0, plays = 0, last = 0, tick = Date.now();
const act = () => { last = Date.now(); };
["keydown", "pointerdown", "input"].forEach((e) => addEventListener(e, act));
const audio = document.getElementById("audio");
audio.addEventListener("play", () => { plays++; act(); });
setInterval(() => { const now = Date.now(); if (current && document.visibilityState === "visible" && (now - last < 30000 || !audio.paused)) seconds += Math.min(now - tick, 2000) / 1000; tick = now; }, 500);
async function next() {
  const r = await (await fetch("/api/next?t=" + t)).json();
  const s = r.stats;
  document.getElementById("meta").textContent = s.corrected ? s.corrected + " done, median " + s.median_seconds + " s, " + s.minutes_per_100_clips + " min per 100 clips" : "";
  if (r.finished) { current = null; document.getElementById("clip").hidden = true; document.getElementById("title").textContent = "All " + r.total + " clips done"; return; }
  current = r; seconds = 0; plays = 0; last = 0;
  document.getElementById("title").textContent = "Clip " + (r.total - r.left + 1) + " of " + r.total + " (" + r.language + ", " + r.class + ")";
  document.getElementById("text").value = r.text;
  document.getElementById("audioOnly").checked = false;
  audio.src = "/audio/" + r.index + "?t=" + t;
  document.getElementById("text").focus();
}
async function save(skipped) {
  if (!current) return;
  const body = { index: current.index, seconds, plays, skipped, text: document.getElementById("text").value, audio_only: document.getElementById("audioOnly").checked };
  const saving = current;
  current = null;
  let ok = false;
  try { ok = (await fetch("/api/save?t=" + t, { method: "POST", body: JSON.stringify(body) })).ok; } catch {}
  if (!ok) { current = saving; document.getElementById("meta").textContent = "Not saved. Check the terminal, then press Save again."; return; }
  next();
}
document.getElementById("save").onclick = () => save(false);
document.getElementById("skip").onclick = () => save(true);
next();
</script></body></html>`;
