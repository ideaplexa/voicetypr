const assert = require("node:assert/strict");
const { execFile, execFileSync, spawn } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { describe, test } = require("node:test");
const { promisify } = require("node:util");

const execFileAsync = promisify(execFile);
const BUILD_SH = path.join(__dirname, "..", "sidecar", "parakeet-swift", "build.sh");

function spawnCapture(cmd, args, opts) {
  return new Promise((resolve, reject) => {
    const child = spawn(cmd, args, opts);
    let stdout = "";
    let stderr = "";
    child.stdout?.setEncoding("utf8");
    child.stderr?.setEncoding("utf8");
    child.stdout?.on("data", (d) => { stdout += d; });
    child.stderr?.on("data", (d) => { stderr += d; });
    child.on("error", reject);
    child.on("close", (status) => resolve({ status, stdout, stderr }));
  });
}

const FAKE_SWIFT = String.raw`#!/bin/sh
if [ "$1" = package ]; then
  tdt=".build/checkouts/FluidAudio/Sources/FluidAudio/ASR/Parakeet/SlidingWindow/TDT"
  mkdir -p "$tdt"
  echo '&& Self.shouldRecoverEmptyDecode(' > "$tdt/AsrManager+Pipeline.swift"
  exit 0
fi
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
  if [ -n "$FAKE_SIDECAR_OUTPUT" ]; then
    printf "echo '%s'\n" "$FAKE_SIDECAR_OUTPUT"
  else
    printf '%s\n' "echo '{\"type\":\"$type\",\"config\":\"$cfg\"}'"
  fi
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
  delete baseEnv.CI;
  // Off unless a test opts in, so tests never touch the developer's real cache.
  baseEnv.PARAKEET_SWIFT_CACHE = "0";
  delete baseEnv.PARAKEET_SWIFT_CACHE_DIR;
  delete baseEnv.FAKE_SIDECAR_TYPE;
  delete baseEnv.FAKE_SIDECAR_OUTPUT;
  const run = async (...args) =>
    (await execFileAsync("bash", ["build.sh", ...args], { cwd: pkg, env: baseEnv, encoding: "utf8" })).stdout;
  const runWithEnv = async (env, ...args) =>
    (await execFileAsync("bash", ["build.sh", ...args], {
      cwd: pkg,
      env: { ...baseEnv, ...env },
      encoding: "utf8",
    })).stdout;
  const runFailure = (...args) => spawnCapture("bash", ["build.sh", ...args], {
    cwd: pkg,
    env: baseEnv,
  });
  const runFailureWithEnv = (env, ...args) => spawnCapture("bash", ["build.sh", ...args], {
    cwd: pkg,
    env: { ...baseEnv, ...env },
  });
  const builds = () => {
    const log = path.join(pkg, "swift-builds.log");
    return fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim().split("\n") : [];
  };
  const triples = () => {
    const log = path.join(pkg, "swift-triples.log");
    return fs.existsSync(log) ? fs.readFileSync(log, "utf8").trim().split("\n") : [];
  };
  const shipped = async (triple) => {
    const dist = path.join(pkg, "dist");
    const name = triple
      ? `parakeet-sidecar-${triple}`
      : fs.readdirSync(dist).find((f) => /^parakeet-sidecar-.+-.+$/.test(f) && !f.endsWith(".build"));
    return (await execFileAsync(path.join(dist, name), [], { encoding: "utf8" })).stdout;
  };
  return { pkg, root, run, runWithEnv, runFailure, runFailureWithEnv, builds, triples, shipped };
}

const resolvedToolCache = new Map();
function resolveTool(tool) {
  if (!resolvedToolCache.has(tool)) {
    resolvedToolCache.set(tool, execFileSync("sh", ["-c", `command -v ${tool}`], { encoding: "utf8" }).trim());
  }
  return resolvedToolCache.get(tool);
}

// A PATH holding only the fakes and the named real tools, to control which JSON
// parser build.sh can find.
function onlyTools(s, ...parsers) {
  const dir = path.join(s.root, `tools-${parsers.join("-") || "none"}`);
  fs.mkdirSync(dir);
  const tools = ["bash", "sh", "dirname", "grep", "sed", "head", "mkdir", "cp", "cmp", "chmod", "ln", "basename", "shasum", "cut", "cat", "find", "du", "ls", ...parsers];
  for (const tool of tools) {
    fs.symlinkSync(resolveTool(tool), path.join(dir, tool));
  }
  return `${path.join(s.root, "bin")}${path.delimiter}${dir}`;
}

const BAD_STATUS_OUTPUTS = [
  '{"type":"error"} {"type":"status"}',
  '{"type":"status"} {"type":"status"}',
  'noise {"type":"status"}',
  '{"type":"status"',
];

describe("parakeet sidecar build.sh", { concurrency: true }, () => {
  test("--if-stale reuses only this configuration's own unchanged sidecar build", async (t) => {
    const s = sidecarPackage();
    t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

    await s.run("release", "--if-stale");
    assert.deepEqual(s.builds(), ["release"]);
    assert.deepEqual(s.triples(), ["release arm64-apple-macosx14.0"]);
    assert.match(await s.run("release", "--if-stale"), /up to date/);
    assert.deepEqual(s.builds(), ["release"], "an unchanged release sidecar is not rebuilt");

    await s.run("debug");
    assert.match(await s.shipped(), /"config":"debug"/);
    await s.run("release", "--if-stale");
    assert.deepEqual(s.builds(), ["release", "debug", "release"], "a debug sidecar never satisfies release");
    assert.match(await s.shipped(), /"config":"release"/);

    await s.run("debug", "--if-stale");
    assert.equal(s.builds().at(-1), "debug", "a release sidecar never satisfies debug");
    await s.run("release", "--if-stale");

    const future = new Date(Date.now() + 60_000);
    fs.utimesSync(path.join(s.pkg, "Sources", "ParakeetSidecar", "main.swift"), future, future);
    const before = s.builds().length;
    await s.run("release", "--if-stale");
    assert.equal(s.builds().length, before + 1, "an edited source rebuilds");
  });

  test("--if-stale rebuilds a sidecar it did not build", async (t) => {
    const s = sidecarPackage();
    t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

    await s.run("release", "--if-stale");
    const dist = path.join(s.pkg, "dist");
    const name = fs.readdirSync(dist).find((f) => /^parakeet-sidecar-.+-.+$/.test(f) && !f.endsWith(".build"));
    fs.writeFileSync(
      path.join(dist, name),
      "#!/bin/sh\n# voicetypr-test-arch: arm64\necho '{\"type\":\"status\",\"config\":\"copied\"}'\n",
      { mode: 0o755 },
    );
    await s.run("release", "--if-stale");
    assert.deepEqual(s.builds(), ["release", "release"]);
    assert.match(await s.shipped(), /"config":"release"/);
  });

  test("--target selects the x86_64 Swift triple and output name", async (t) => {
    const s = sidecarPackage();
    t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

    await s.run("release", "--target", "x86_64-apple-darwin");
    assert.deepEqual(s.triples(), ["release x86_64-apple-macosx14.0"]);
    assert.match(await s.shipped("x86_64-apple-darwin"), /"type":"status"/);
    assert.equal(
      fs.readlinkSync(path.join(s.pkg, "dist", "parakeet-sidecar")),
      "parakeet-sidecar-x86_64-apple-darwin",
    );
  });

  test("PARAKEET_TARGET_TRIPLE is honored when --target is absent", async (t) => {
    const s = sidecarPackage();
    t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

    await s.runWithEnv({ PARAKEET_TARGET_TRIPLE: "x86_64-apple-darwin" }, "release");
    assert.deepEqual(s.triples(), ["release x86_64-apple-macosx14.0"]);
    assert.ok(fs.existsSync(path.join(s.pkg, "dist", "parakeet-sidecar-x86_64-apple-darwin")));
  });

  test("unsupported target triples fail closed", async (t) => {
    const s = sidecarPackage();
    t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

    const result = await s.runFailure("release", "--target", "aarch64-unknown-linux-gnu");
    assert.notEqual(result.status, 0);
    assert.match(result.stderr + result.stdout, /Unsupported macOS target triple/);
    assert.deepEqual(s.builds(), []);
  });

  test("--if-stale rejects a host-arch binary for a cross target even with a valid stamp", async (t) => {
    const s = sidecarPackage();
    t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

    await s.run("release", "--target", "x86_64-apple-darwin", "--if-stale");
    assert.deepEqual(s.builds(), ["release"]);
    const output = path.join(s.pkg, "dist", "parakeet-sidecar-x86_64-apple-darwin");
    fs.writeFileSync(
      output,
      "#!/bin/sh\n# voicetypr-test-arch: arm64\necho '{\"type\":\"status\",\"config\":\"wrong-arch\"}'\n",
      { mode: 0o755 },
    );
    const digest = require("node:crypto").createHash("sha256").update(fs.readFileSync(output)).digest("hex");
    fs.writeFileSync(`${output}.build`, `release ${digest}\n`);

    await s.run("release", "--target", "x86_64-apple-darwin", "--if-stale");
    assert.deepEqual(s.builds(), ["release", "release"], "wrong lipo architecture must never satisfy --if-stale");
    assert.match(fs.readFileSync(output, "utf8"), /voicetypr-test-arch: x86_64/);
  });

  test("the protocol smoke requires type status, not merely any type field", async (t) => {
    const s = sidecarPackage();
    t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

    const result = await s.runFailureWithEnv({ FAKE_SIDECAR_TYPE: "ready" }, "release");
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /Binary verification failed/);
  });

  for (const parser of ["python3", "jq"]) {
    test(`the protocol smoke accepts exactly one status object (${parser})`, async (t) => {
      try {
        resolveTool(parser);
      } catch {
        return t.skip(`${parser} not installed`);
      }
      const s = sidecarPackage();
      t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));
      const PATH = onlyTools(s, parser);

      await s.runWithEnv({ PATH }, "release");
      await Promise.all(BAD_STATUS_OUTPUTS.map(async (output) => {
        const sub = sidecarPackage();
        try {
          const subPath = onlyTools(sub, parser);
          const result = await sub.runFailureWithEnv({ PATH: subPath, FAKE_SIDECAR_OUTPUT: output }, "release");
          assert.notEqual(result.status, 0, output);
          assert.match(result.stderr, /Binary verification failed/, output);
        } finally {
          fs.rmSync(sub.root, { recursive: true, force: true });
        }
      }));
    });
  }

  test("a missing JSON parser fails closed before compiling", async (t) => {
    const s = sidecarPackage();
    t.after(() => fs.rmSync(s.root, { recursive: true, force: true }));

    const result = await s.runFailureWithEnv({ PATH: onlyTools(s) }, "release");
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /python3 or jq is required/);
    assert.deepEqual(s.builds(), []);
  });

  test("--if-stale reuses content-addressed cached sidecar across fresh worktrees and invalidates on input or config changes", async (t) => {
    const cacheDir = fs.mkdtempSync(path.join(os.tmpdir(), "parakeet-cache-"));
    const cache = { PARAKEET_SWIFT_CACHE: "1", PARAKEET_SWIFT_CACHE_DIR: cacheDir };
    const wt1 = sidecarPackage();
    const wt2 = sidecarPackage();
    t.after(() => {
      fs.rmSync(cacheDir, { recursive: true, force: true });
      fs.rmSync(wt1.root, { recursive: true, force: true });
      fs.rmSync(wt2.root, { recursive: true, force: true });
    });

    // Worktree 1 compiles and populates the shared cache.
    await wt1.runWithEnv(cache, "release", "--if-stale");
    assert.deepEqual(wt1.builds(), ["release"]);

    // Worktree 2 starts with an empty dist/ and restores from cache with zero swift builds.
    const out = await wt2.runWithEnv(cache, "release", "--if-stale");
    assert.match(out, /Restored release sidecar from cache/);
    assert.deepEqual(wt2.builds(), [], "fresh worktree with identical inputs should not run swift build");
    assert.match(await wt2.shipped(), /"config":"release"/);

    // Subsequent --if-stale in worktree 2 hits the local stamp fast path.
    assert.match(await wt2.runWithEnv(cache, "release", "--if-stale"), /up to date/);
    assert.deepEqual(wt2.builds(), []);

    // Different config (debug) misses the release cache entry and compiles.
    await wt2.runWithEnv(cache, "debug", "--if-stale");
    assert.deepEqual(wt2.builds(), ["debug"]);

    // Editing any Swift source invalidates the cache key and triggers a real build.
    fs.writeFileSync(path.join(wt2.pkg, "Sources", "ParakeetSidecar", "main.swift"), "print(2)\n");
    await wt2.runWithEnv(cache, "release", "--if-stale");
    assert.deepEqual(wt2.builds(), ["debug", "release"]);
  });

  test("corrupted cached sidecar is rejected and rebuilt, and PARAKEET_SWIFT_CACHE=0 bypasses cache", async (t) => {
    const cacheDir = fs.mkdtempSync(path.join(os.tmpdir(), "parakeet-cache-bad-"));
    const cache = { PARAKEET_SWIFT_CACHE: "1", PARAKEET_SWIFT_CACHE_DIR: cacheDir };
    const wt1 = sidecarPackage();
    const wt2 = sidecarPackage();
    const wt3 = sidecarPackage();
    t.after(() => {
      fs.rmSync(cacheDir, { recursive: true, force: true });
      fs.rmSync(wt1.root, { recursive: true, force: true });
      fs.rmSync(wt2.root, { recursive: true, force: true });
      fs.rmSync(wt3.root, { recursive: true, force: true });
    });

    await wt1.runWithEnv(cache, "release", "--if-stale");
    assert.deepEqual(wt1.builds(), ["release"]);

    // PARAKEET_SWIFT_CACHE=0 bypasses cache even on an exact match.
    await wt3.runWithEnv({ ...cache, PARAKEET_SWIFT_CACHE: "0" }, "release", "--if-stale");
    assert.deepEqual(wt3.builds(), ["release"]);

    // CI and release builds never ship a cached binary.
    fs.rmSync(path.join(wt3.pkg, "dist"), { recursive: true, force: true });
    await wt3.runWithEnv({ ...cache, CI: "true" }, "release", "--if-stale");
    assert.deepEqual(wt3.builds(), ["release", "release"]);

    // Tamper with the cached binary so sha256 fails.
    const entry = fs.readdirSync(cacheDir)[0];
    const cachedBin = path.join(cacheDir, entry, "parakeet-sidecar-aarch64-apple-darwin");
    fs.appendFileSync(cachedBin, "\n# tampered\n");

    await wt2.runWithEnv(cache, "release", "--if-stale");
    assert.deepEqual(wt2.builds(), ["release"], "corrupted cache entry must trigger a fresh build");
    assert.match(await wt2.shipped(), /"config":"release"/);
  });
});
