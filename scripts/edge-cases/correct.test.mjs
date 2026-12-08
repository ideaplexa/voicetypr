import { chmodSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, test } from "vitest";
import { correctionStats, startCorrectionServer } from "./correct.mjs";

test("the correction page serves each queued clip once and records the seconds spent", async () => {
  const dir = mkdtempSync(join(tmpdir(), "correct-"));
  const audio = join(dir, "a.wav");
  writeFileSync(audio, "RIFF fake");
  const queue = join(dir, "queue.jsonl");
  const out = join(dir, "corrections.jsonl");
  const row = (file) => JSON.stringify({ file, audio_path: audio, language: "en", class: "names", input: "call mary at nine" });
  writeFileSync(queue, row("a") + "\n" + row("b") + "\n");
  const server = await startCorrectionServer({ queue, out });
  try {
    const base = server.url.split("/?")[0];
    expect((await fetch(base + "/api/next")).status).toBe(403);
    const first = await (await fetch(base + "/api/next?t=" + server.token)).json();
    expect(first).toMatchObject({ index: 0, total: 2, text: "call mary at nine" });
    const sound = await fetch(base + "/audio/0?t=" + server.token);
    expect(sound.headers.get("content-type")).toBe("audio/wav");
    expect(await sound.text()).toBe("RIFF fake");
    const save = (body) => fetch(base + "/api/save?t=" + server.token, { method: "POST", body: JSON.stringify(body) });
    expect((await save({ index: 0, seconds: 12.34, plays: 2, text: " Call Marie at nine. ", audio_only: true })).status).toBe(200);
    expect((await save({ index: 0, seconds: 3, text: "again" })).status).toBe(409);
    expect((await save({ index: 1, seconds: -1, text: "x" })).status).toBe(400);
    expect((await save({ index: "constructor", seconds: 1, text: "x" })).status).toBe(400);
    const { request } = await import("node:http");
    const forged = await new Promise((resolve) => request(base + "/api/next?t=" + server.token, { headers: { host: "evil.example:80" } }, (res) => resolve(res.statusCode)).end());
    expect(forged).toBe(403);
    expect((await (await fetch(base + "/api/next?t=" + server.token)).json()).index).toBe(1);
    expect((await save({ index: 1, seconds: 4, skipped: true })).status).toBe(200);
    expect((await (await fetch(base + "/api/next?t=" + server.token)).json()).finished).toBe(true);
  } finally {
    await server.close();
  }
  const rows = readFileSync(out, "utf8").trim().split("\n").map((line) => JSON.parse(line));
  expect(rows[0]).toMatchObject({ file: "a", task: "target", who: "someone", corrected: "Call Marie at nine.", seconds: 12.3, plays: 2, audio_only: true, skipped: false });
  expect(rows[0]).not.toHaveProperty("audio_path");
  expect(correctionStats(rows)).toEqual({ corrected: 1, skipped: 1, median_seconds: 12.3, minutes_per_100_clips: 13.6, audio_only_errors: 1 });
  const second = await startCorrectionServer({ queue, out, who: "moinul" });
  try {
    const next = await (await fetch(second.url.split("/?")[0] + "/api/next?t=" + second.token)).json();
    expect(next.index).toBe(0);
  } finally {
    await second.close();
  }
  await expect(startCorrectionServer({ queue, out: dir })).rejects.toThrow(/must be a file/);
  const locked = join(dir, "locked.jsonl");
  writeFileSync(locked, "");
  chmodSync(locked, 0o444);
  const broken = await startCorrectionServer({ queue, out: locked, who: "moinul" });
  try {
    const save = await fetch(broken.url.split("/?")[0] + "/api/save?t=" + broken.token, { method: "POST", body: JSON.stringify({ index: 0, seconds: 1, text: "x" }) });
    expect(save.status).toBe(500);
    expect((await fetch(broken.url.split("/?")[0] + "/api/next?t=" + broken.token)).status).toBe(200);
  } finally {
    await broken.close();
  }
});
