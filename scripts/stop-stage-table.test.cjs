const test = require("node:test");
const assert = require("node:assert/strict");
const { formatTable, parseLines } = require("./stop-stage-table.cjs");

const take = (take, engine, fields = {}) => ({
  kind: "take",
  engine,
  clip: "fleurs-en-5s",
  take,
  model_cold: 0,
  model_load_ms: 0,
  ...fields,
});

function column(table, header) {
  const lines = table.trim().split("\n");
  const headers = lines[0].split("|").map((s) => s.trim());
  const index = headers.indexOf(header);
  assert.notEqual(index, -1, `no column ${header} in ${lines[0]}`);
  return Object.fromEntries(
    lines.slice(2).map((line) => {
      const cells = line.split("|").map((s) => s.trim());
      return [cells[1], cells[index]];
    }),
  );
}

test("the first load is cold and later takes are warm medians", () => {
  const lines = [
    take(1, "parakeet", { model_cold: 1, model_load_ms: 900, decode_ms: 400 }),
    take(2, "parakeet", { decode_ms: 100 }),
    take(3, "parakeet", { decode_ms: 300 }),
    take(4, "parakeet", { decode_ms: 120 }),
    take(5, "parakeet", { decode_ms: 110 }),
    { kind: "cli", engine: "parakeet", clip: "fleurs-en-5s", take: 0, decode_ms: 100 },
  ];
  const table = formatTable([{ name: "5s", lines }]);
  const cold = column(table, "5s: parakeet cold (n=1)");
  const warm = column(table, "5s: parakeet warm (n=4)");
  assert.equal(cold["Model load"], "900.0");
  assert.equal(cold["Decode"], "400.0");
  assert.equal(warm["Model load"], "0.0");
  assert.equal(warm["Decode"], "115.0");
  assert.equal(warm["Decode / CLI decode"], "1.15");
});

test("resident Parakeet stays warm across a Whisper take", () => {
  const lines = [
    take(1, "parakeet", { model_cold: 1, model_load_ms: 900 }),
    take(2, "whisper", { model_cold: 1, model_load_ms: 200 }),
    take(3, "parakeet", { decode_ms: 150 }),
  ];
  const table = formatTable([{ name: "reload", lines }]);
  assert.equal(column(table, "reload: parakeet warm (n=1)")["Decode"], "150.0");
  assert.doesNotMatch(table, /parakeet reload/);
});

test("a Parakeet load after a Whisper take is its reload, not a warm take", () => {
  const lines = [
    take(1, "parakeet", { model_cold: 1, model_load_ms: 900 }),
    take(2, "whisper", { model_cold: 1, model_load_ms: 200 }),
    take(3, "parakeet", { model_cold: 1, model_load_ms: 1500 }),
  ];
  const table = formatTable([{ name: "reload", lines }]);
  assert.equal(column(table, "reload: parakeet cold (n=1)")["Model load"], "900.0");
  assert.equal(column(table, "reload: whisper cold (n=1)")["Model load"], "200.0");
  assert.equal(column(table, "reload: parakeet reload (n=1)")["Model load"], "1500.0");
});

test("a stage a take did not run, or a ratio with no CLI decode, shows a dash", () => {
  const table = formatTable([{ name: "r", lines: [take(1, "whisper", { decode_ms: 50 })] }]);
  const warm = column(table, "r: whisper warm (n=1)");
  assert.equal(warm["Hotkey to handler"], "–");
  assert.equal(warm["Decode / CLI decode"], "–");
});

test("lines parse from CRLF JSONL with blank lines", () => {
  assert.deepEqual(parseLines('{"a":1}\r\n\r\n{"a":2}\r\n'), [{ a: 1 }, { a: 2 }]);
});
