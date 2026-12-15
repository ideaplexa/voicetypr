#!/usr/bin/env node
// After the takes: the test profile has no History row and no saved recording,
// so a headless take wrote nothing a user would see. Prints counts only.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { appDataDir, parseArgs } from "./lib.mjs";

const args = parseArgs(process.argv.slice(2), { values: new Set(["identifier"]), flags: new Set() });
if (!args.identifier || args.identifier === "com.ideaplexa.voicetypr") {
  console.error("check-profile: pass your test identifier");
  process.exit(2);
}
const dir = appDataDir(args.identifier);
const historyPath = join(dir, "transcriptions");
const history = existsSync(historyPath) ? Object.keys(JSON.parse(readFileSync(historyPath, "utf8"))).length : 0;
const recordingsDir = join(dir, "recordings");
const recordings = existsSync(recordingsDir) ? readdirSync(recordingsDir).length : 0;
console.log(JSON.stringify({ history_rows: history, saved_recordings: recordings }));
process.exit(history === 0 && recordings === 0 ? 0 : 1);
