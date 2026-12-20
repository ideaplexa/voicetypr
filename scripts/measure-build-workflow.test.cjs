const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const repo = path.resolve(__dirname, "..");
const readNormalized = (filePath) => fs.readFileSync(filePath, "utf8").replace(/\r\n/g, "\n");
const workflow = (name) => readNormalized(path.join(repo, ".github", "workflows", name));

test("measure-build is an off-by-default Cargo feature", () => {
  const manifest = readNormalized(path.join(repo, "src-tauri", "Cargo.toml"));
  const featuresSection = manifest.split(/^\[features\]\s*$/m)[1]?.split(/^\[/m)[0] ?? "";
  assert.match(featuresSection, /^\s*default\s*=\s*\[\s*\]\s*$/m);
  assert.match(featuresSection, /^\s*measure-build\s*=\s*\[\s*\]\s*$/m);
});

test("no workflow other than windows-measure.yml ever mentions measure-build", () => {
  const dir = path.join(repo, ".github", "workflows");
  const files = fs
    .readdirSync(dir)
    .filter((name) => /\.(yml|yaml)$/.test(name) && name !== "windows-measure.yml");
  assert.ok(files.includes("release.yml"), "release.yml must be checked");
  assert.ok(files.includes("store-msix.yml"), "store-msix.yml must be checked");
  assert.ok(files.includes("native-ci.yml"), "native-ci.yml must be checked");
  for (const name of files) {
    assert.equal(workflow(name).includes("measure-build"), false, `${name} must not mention measure-build`);
    assert.equal(workflow(name).includes("--all-features"), false, `${name} must not pass --all-features`);
  }
});

test("only the isolated Windows measure workflow compiles measure-build for the measure identifier", () => {
  const measure = workflow("windows-measure.yml");
  const buildLine = measure
    .split("\n")
    .find((line) => line.includes("pnpm tauri build"));
  assert.ok(buildLine, "windows-measure.yml must run pnpm tauri build");
  assert.ok(buildLine.includes("--features measure-build"), "measure build must enable measure-build feature");
  assert.ok(buildLine.includes("--config measure.conf.json"), "measure build must apply measure.conf.json overlay");
  assert.match(measure, /MEASURE_ID:\s*com\.ideaplexa\.voicetypr\.measure/);
  assert.match(measure, /identifier\s*=\s*\$env:MEASURE_ID/);
  assert.match(measure, /The measure build must never use the real identifier/);
});
