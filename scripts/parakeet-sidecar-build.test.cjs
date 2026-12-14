const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const BUILD_SH = path.join(__dirname, "..", "sidecar", "parakeet-swift", "build.sh");

const FAKE_SWIFT = `#!/bin/sh
cfg=release
show=false
while [ $# -gt 0 ]; do
  case "$1" in
    -c) cfg=$2; shift ;;
    --show-bin-path) show=true ;;
  esac
  shift
done
dir="$PWD/.build/$cfg"
if [ "$show" = true ]; then echo "$dir"; exit 0; fi
echo "$cfg" >> "$PWD/swift-builds.log"
mkdir -p "$dir"
printf '#!/bin/sh\\necho "{\\\\"type\\\\":\\\\"status\\\\",\\\\"config\\\\":\\\\"%s\\\\"}"\\n' "$cfg" > "$dir/ParakeetSidecar"
chmod +x "$dir/ParakeetSidecar"
`;

function sidecarPackage() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "parakeet-build-"));
  const pkg = path.join(root, "parakeet-swift");
  const bin = path.join(root, "bin");
  fs.mkdirSync(path.join(pkg, "Sources", "ParakeetSidecar"), { recursive: true });
  fs.mkdirSync(bin);
  fs.copyFileSync(BUILD_SH, path.join(pkg, "build.sh"));
  fs.writeFileSync(path.join(pkg, "Sources", "ParakeetSidecar", "main.swift"), "print(1)\n");
  fs.writeFileSync(path.join(pkg, "Package.swift"), "// swift-tools-version:6.0\n");
  fs.writeFileSync(path.join(pkg, "Package.resolved"), "{}\n");
  fs.writeFileSync(path.join(bin, "swift"), FAKE_SWIFT, { mode: 0o755 });
  const past = new Date(Date.now() - 3_600_000);
  for (const input of ["Sources/ParakeetSidecar/main.swift", "Sources/ParakeetSidecar", "Sources", "Package.swift", "Package.resolved", "build.sh"]) {
    fs.utimesSync(path.join(pkg, input), past, past);
  }
  const env = { ...process.env, PATH: `${bin}${path.delimiter}${process.env.PATH}` };
  delete env.PARAKEET_SWIFT_SCRATCH;
  const run = (...args) => execFileSync("bash", ["build.sh", ...args], { cwd: pkg, env, encoding: "utf8" });
  const builds = () => {
    const log = path.join(pkg, "swift-builds.log");
    return fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim().split("\n") : [];
  };
  const shipped = () => {
    const dist = path.join(pkg, "dist");
    const name = fs.readdirSync(dist).find((f) => /^parakeet-sidecar-.+-.+$/.test(f) && !f.endsWith(".build"));
    return execFileSync(path.join(dist, name), { stdio: ["ignore", "pipe", "pipe"], encoding: "utf8" });
  };
  return { pkg, root, run, builds, shipped };
}

test("--if-stale reuses only this configuration's own unchanged sidecar build", (t) => {
  const s = sidecarPackage();
  t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

  s.run("release", "--if-stale");
  assert.deepEqual(s.builds(), ["release"]);
  assert.match(s.run("release", "--if-stale"), /up to date/);
  assert.deepEqual(s.builds(), ["release"], "an unchanged release sidecar is not rebuilt");

  s.run("debug");
  assert.match(s.shipped(), /"config":"debug"/);
  s.run("release", "--if-stale");
  assert.deepEqual(s.builds(), ["release", "debug", "release"], "a debug sidecar never satisfies release");
  assert.match(s.shipped(), /"config":"release"/);

  s.run("debug", "--if-stale");
  assert.equal(s.builds().at(-1), "debug", "a release sidecar never satisfies debug");
  s.run("release", "--if-stale");

  const future = new Date(Date.now() + 60_000);
  fs.utimesSync(path.join(s.pkg, "Sources", "ParakeetSidecar", "main.swift"), future, future);
  const before = s.builds().length;
  s.run("release", "--if-stale");
  assert.equal(s.builds().length, before + 1, "an edited source rebuilds");
});

test("--if-stale rebuilds a sidecar it did not build", (t) => {
  const s = sidecarPackage();
  t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

  s.run("release", "--if-stale");
  const dist = path.join(s.pkg, "dist");
  const name = fs.readdirSync(dist).find((f) => /^parakeet-sidecar-.+-.+$/.test(f) && !f.endsWith(".build"));
  fs.writeFileSync(path.join(dist, name), "#!/bin/sh\necho '{\"type\":\"status\",\"config\":\"copied\"}'\n", { mode: 0o755 });
  s.run("release", "--if-stale");
  assert.deepEqual(s.builds(), ["release", "release"]);
  assert.match(s.shipped(), /"config":"release"/);
});
