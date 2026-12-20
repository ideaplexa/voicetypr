const test = require("node:test");
const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const SCRIPT = path.join(__dirname, "check-file-sizes.mjs");

function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "file-size-ratchet-"));
  for (const dir of ["src", "src-tauri/src", "scripts"]) fs.mkdirSync(path.join(root, dir), { recursive: true });
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  return root;
}

function writeLines(root, relative, lines) {
  const file = path.join(root, relative);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${Array.from({ length: lines }, (_, index) => `// line ${index + 1}`).join("\n")}\n`);
}

function writeRatchet(root, ratchet) {
  fs.writeFileSync(path.join(root, "scripts", "file-size-ratchet.json"), `${JSON.stringify(ratchet, null, 2)}\n`);
}

function readRatchet(root) {
  return JSON.parse(fs.readFileSync(path.join(root, "scripts", "file-size-ratchet.json"), "utf8"));
}

function run(root, args = []) {
  return spawnSync(process.execPath, [SCRIPT, ...args], { cwd: root, encoding: "utf8" });
}

test("a new production file passes at 600 lines and fails at 601", (t) => {
  const root = fixture(t);
  writeLines(root, "src/feature.ts", 600);
  let result = run(root);
  assert.equal(result.status, 0, result.stderr);

  writeLines(root, "src/feature.ts", 601);
  result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /src\/feature\.ts: 601 lines exceeds production ceiling 600/);
  assert.match(result.stderr, /split it into cohesive modules; do not grow oversized files/);
});

test("a new test file passes at 700 lines and fails at 701", (t) => {
  const root = fixture(t);
  writeLines(root, "src/feature.test.ts", 700);
  let result = run(root);
  assert.equal(result.status, 0, result.stderr);

  writeLines(root, "src/feature.test.ts", 701);
  result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /src\/feature\.test\.ts: 701 lines exceeds test ceiling 700/);
});

test("a grandfathered file passes at its cap, fails one line above it, and passes after shrinking", (t) => {
  const root = fixture(t);
  writeLines(root, "src-tauri/src/oversized.rs", 800);
  writeRatchet(root, { "src-tauri/src/oversized.rs": 800 });
  let result = run(root);
  assert.equal(result.status, 0, result.stderr);

  writeLines(root, "src-tauri/src/oversized.rs", 801);
  result = run(root);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /src-tauri\/src\/oversized\.rs: 801 lines exceeds ratchet cap 800/);

  writeLines(root, "src-tauri/src/oversized.rs", 799);
  result = run(root);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stderr, /shrank from cap 800 to 799 lines/);
});

test("--update drops files at or below the ceiling, drops missing files, and tightens shrunk caps", (t) => {
  const root = fixture(t);
  writeLines(root, "src/oversized.ts", 800);
  writeLines(root, "src/small.ts", 590);
  writeRatchet(root, {
    "src/missing.ts": 1000,
    "src/oversized.ts": 900,
    "src/small.ts": 650,
  });

  const result = run(root, ["--update"]);
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(readRatchet(root), { "src/oversized.ts": 800 });
});

test("--update never raises an existing cap unless --allow-raise is explicit", (t) => {
  const root = fixture(t);
  writeLines(root, "src/oversized.ts", 801);
  writeRatchet(root, { "src/oversized.ts": 800 });

  let result = run(root, ["--update"]);
  assert.equal(result.status, 1);
  assert.deepEqual(readRatchet(root), { "src/oversized.ts": 800 });
  assert.match(result.stderr, /801 lines exceeds ratchet cap 800/);

  result = run(root, ["--update", "--allow-raise"]);
  assert.equal(result.status, 0, result.stderr);
  assert.deepEqual(readRatchet(root), { "src/oversized.ts": 801 });
});
