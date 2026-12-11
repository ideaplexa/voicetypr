#!/usr/bin/env node
// Fetch the pinned public LibriSpeech test-clean clips the RC check plays.
// Usage: node scripts/rc-check/fetch-clips.mjs --out <dir>
// Writes <dir>/<id>.flac and <dir>/references.json (the clips' reference text,
// CC BY 4.0). Prints ids and counts only. Every file must match its pinned hash.
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const pins = JSON.parse(readFileSync(join(here, "clips.json"), "utf8"));
const API = "https://datasets-server.huggingface.co/rows?dataset=openslr/librispeech_asr&config=clean&split=test";

const outIndex = process.argv.indexOf("--out");
if (outIndex < 0 || !process.argv[outIndex + 1]) {
  console.error("Usage: fetch-clips.mjs --out <dir>");
  process.exit(2);
}
const out = resolve(process.argv[outIndex + 1]);
mkdirSync(out, { recursive: true });

const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function retry(work) {
  for (let attempt = 1; ; attempt += 1) {
    try {
      return await work();
    } catch (error) {
      if (attempt >= 4) throw error;
      await sleep(2000 * attempt);
    }
  }
}

const referencesPath = join(out, "references.json");
const references = existsSync(referencesPath) ? JSON.parse(readFileSync(referencesPath, "utf8")) : {};
let fetched = 0;
for (const clip of pins.clips) {
  const file = join(out, `${clip.id}.flac`);
  if (existsSync(file) && sha256(readFileSync(file)) === clip.sha256 && references[clip.id]) continue;
  const row = await retry(async () => {
    const response = await fetch(`${API}&offset=${clip.row}&length=1`);
    if (!response.ok) throw new Error(`rows API ${response.status}`);
    return (await response.json()).rows[0].row;
  });
  if (row.id !== clip.id) throw new Error(`Row ${clip.row} is ${row.id}, expected ${clip.id}`);
  const bytes = await retry(async () => {
    const response = await fetch(row.audio[0].src);
    if (!response.ok) throw new Error(`audio ${response.status}`);
    return Buffer.from(await response.arrayBuffer());
  });
  if (sha256(bytes) !== clip.sha256) throw new Error(`${clip.id}: audio does not match its pinned hash`);
  writeFileSync(file, bytes);
  references[clip.id] = row.text;
  fetched += 1;
}
writeFileSync(referencesPath, JSON.stringify(references, null, 1));
console.log(`rc-check clips: ${pins.clips.length} ready (${fetched} fetched)`);
