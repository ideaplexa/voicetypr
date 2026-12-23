const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const BUILD_SH = path.join(__dirname, "..", "sidecar", "parakeet-swift", "build.sh");

const FAKE_SWIFT = String.raw`#!/bin/sh
cfg=release
show=false
triple=""
type=$FAKE_SIDECAR_TYPE
[ -n "$type" ] || type=status
while [ $# -gt 0 ]; do
  case "$1" in
    -c) cfg=$2; shift ;;
    --triple) triple=$2; shift ;;
    --show-bin-path) show=true ;;
    --scratch-path) shift ;;
  esac
  shift
done
case "$triple" in
  arm64-apple-macosx14.0) arch=arm64 ;;
  x86_64-apple-macosx14.0) arch=x86_64 ;;
  "") echo "missing --triple" >&2; exit 2 ;;
  *) echo "unexpected triple: $triple" >&2; exit 2 ;;
esac
dir="$PWD/.build/$triple/$cfg"
if [ "$show" = true ]; then echo "$dir"; exit 0; fi
echo "$cfg" >> "$PWD/swift-builds.log"
echo "$cfg $triple" >> "$PWD/swift-triples.log"
mkdir -p "$dir"
{
  printf '%s\n' '#!/bin/sh'
  printf '# voicetypr-test-arch: %s\n' "$arch"
  printf '%s\n' "echo '{\"type\":\"$type\",\"config\":\"$cfg\"}'"
} > "$dir/ParakeetSidecar"
chmod +x "$dir/ParakeetSidecar"
`;

const FAKE_LIPO = String.raw`#!/bin/sh
[ "$1" = "-archs" ] || exit 1
arch=$(sed -n 's/^# voicetypr-test-arch: //p' "$2" | head -1)
[ -n "$arch" ] || exit 1
echo "$arch"
`;

const FAKE_UNAME = String.raw`#!/bin/sh
if [ "$1" = "-m" ]; then echo arm64; else echo Darwin; fi
`;

const FAKE_ARCH = String.raw`#!/bin/sh
if [ "$1" = "-x86_64" ]; then shift; exec "$@"; fi
exec "$@"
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
  for (const [name, source] of [
    ["swift", FAKE_SWIFT],
    ["lipo", FAKE_LIPO],
    ["uname", FAKE_UNAME],
    ["arch", FAKE_ARCH],
  ]) {
    fs.writeFileSync(path.join(bin, name), source, { mode: 0o755 });
  }
  const past = new Date(Date.now() - 3_600_000);
  for (const input of ["Sources/ParakeetSidecar/main.swift", "Sources/ParakeetSidecar", "Sources", "Package.swift", "Package.resolved", "build.sh"]) {
    fs.utimesSync(path.join(pkg, input), past, past);
  }
  const baseEnv = { ...process.env, PATH: `${bin}${path.delimiter}${process.env.PATH}` };
  delete baseEnv.PARAKEET_SWIFT_SCRATCH;
  delete baseEnv.PARAKEET_TARGET_TRIPLE;
  delete baseEnv.FAKE_SIDECAR_TYPE;
  const run = (...args) => execFileSync("bash", ["build.sh", ...args], { cwd: pkg, env: baseEnv, encoding: "utf8" });
  const runWithEnv = (env, ...args) => execFileSync("bash", ["build.sh", ...args], {
    cwd: pkg,
    env: { ...baseEnv, ...env },
    encoding: "utf8",
  });
  const runFailure = (...args) => spawnSync("bash", ["build.sh", ...args], {
    cwd: pkg,
    env: baseEnv,
    encoding: "utf8",
  });
  const runFailureWithEnv = (env, ...args) => spawnSync("bash", ["build.sh", ...args], {
    cwd: pkg,
    env: { ...baseEnv, ...env },
    encoding: "utf8",
  });
  const builds = () => {
    const log = path.join(pkg, "swift-builds.log");
    return fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim().split("\n") : [];
  };
  const triples = () => {
    const log = path.join(pkg, "swift-triples.log");
    return fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim().split("\n") : [];
  };
  const shipped = (triple) => {
    const dist = path.join(pkg, "dist");
    const name = triple
      ? `parakeet-sidecar-${triple}`
      : fs.readdirSync(dist).find((f) => /^parakeet-sidecar-.+-.+$/.test(f) && !f.endsWith(".build"));
    return execFileSync(path.join(dist, name), { stdio: ["ignore", "pipe", "pipe"], encoding: "utf8" });
  };
  return { pkg, root, run, runWithEnv, runFailure, runFailureWithEnv, builds, triples, shipped };
}

test("--if-stale reuses only this configuration's own unchanged sidecar build", (t) => {
  const s = sidecarPackage();
  t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

  s.run("release", "--if-stale");
  assert.deepEqual(s.builds(), ["release"]);
  assert.deepEqual(s.triples(), ["release arm64-apple-macosx14.0"]);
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
  fs.writeFileSync(
    path.join(dist, name),
    "#!/bin/sh\n# voicetypr-test-arch: arm64\necho '{\"type\":\"status\",\"config\":\"copied\"}'\n",
    { mode: 0o755 },
  );
  s.run("release", "--if-stale");
  assert.deepEqual(s.builds(), ["release", "release"]);
  assert.match(s.shipped(), /"config":"release"/);
});

test("--target selects the x86_64 Swift triple and output name", (t) => {
  const s = sidecarPackage();
  t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

  s.run("release", "--target", "x86_64-apple-darwin");
  assert.deepEqual(s.triples(), ["release x86_64-apple-macosx14.0"]);
  assert.match(s.shipped("x86_64-apple-darwin"), /"type":"status"/);
  assert.equal(
    fs.readlinkSync(path.join(s.pkg, "dist", "parakeet-sidecar")),
    "parakeet-sidecar-x86_64-apple-darwin",
  );
});

test("PARAKEET_TARGET_TRIPLE is honored when --target is absent", (t) => {
  const s = sidecarPackage();
  t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

  s.runWithEnv({ PARAKEET_TARGET_TRIPLE: "x86_64-apple-darwin" }, "release");
  assert.deepEqual(s.triples(), ["release x86_64-apple-macosx14.0"]);
  assert.ok(fs.existsSync(path.join(s.pkg, "dist", "parakeet-sidecar-x86_64-apple-darwin")));
});

test("unsupported target triples fail closed", (t) => {
  const s = sidecarPackage();
  t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

  const result = s.runFailure("release", "--target", "aarch64-unknown-linux-gnu");
  assert.notEqual(result.status, 0);
  assert.match(result.stderr + result.stdout, /Unsupported macOS target triple/);
  assert.deepEqual(s.builds(), []);
});

test("--if-stale rejects a host-arch binary for a cross target even with a valid stamp", (t) => {
  const s = sidecarPackage();
  t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

  s.run("release", "--target", "x86_64-apple-darwin", "--if-stale");
  assert.deepEqual(s.builds(), ["release"]);
  const output = path.join(s.pkg, "dist", "parakeet-sidecar-x86_64-apple-darwin");
  fs.writeFileSync(
    output,
    "#!/bin/sh\n# voicetypr-test-arch: arm64\necho '{\"type\":\"status\",\"config\":\"wrong-arch\"}'\n",
    { mode: 0o755 },
  );
  const digest = require("node:crypto").createHash("sha256").update(fs.readFileSync(output)).digest("hex");
  fs.writeFileSync(`${output}.build`, `release ${digest}\n`);

  s.run("release", "--target", "x86_64-apple-darwin", "--if-stale");
  assert.deepEqual(s.builds(), ["release", "release"], "wrong lipo architecture must never satisfy --if-stale");
  assert.match(fs.readFileSync(output, "utf8"), /voicetypr-test-arch: x86_64/);
});

test("the protocol smoke requires type status, not merely any type field", (t) => {
  const s = sidecarPackage();
  t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

  const result = s.runFailureWithEnv({ FAKE_SIDECAR_TYPE: "ready" }, "release");
  assert.notEqual(result.status, 0);
  assert.match(result.stderr, /Binary verification failed/);
});
