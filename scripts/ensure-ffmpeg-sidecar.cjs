#!/usr/bin/env node
// Ensures ffmpeg/ffprobe sidecar binaries exist without relying on system installs.
// Downloads pinned archives per platform, extracts, and places binaries under sidecar/ffmpeg/dist.
// macOS (arm64): sidecar/ffmpeg/dist/ffmpeg, ffprobe (+ arch symlinks)
// Windows (x64): sidecar/ffmpeg/dist/ffmpeg.exe, ffprobe.exe (+ target-triple copies)
const fs = require('fs');
const path = require('path');
const os = require('os');
const cp = require('child_process');
const crypto = require('crypto');

function ensureDir(p) {
  if (!fs.existsSync(p)) fs.mkdirSync(p, { recursive: true });
}

function run(cmd, args, cwd) {
  cp.execFileSync(cmd, args, { stdio: 'inherit', cwd });
}

function download(url, outFile) {
  console.log(`[ensure-ffmpeg-sidecar] Downloading ${url}`);
  // Use curl if available
  try {
    // -sS: silent but show errors; -L: follow redirects; -f: fail on HTTP errors
    // --http1.1: force HTTP/1.1 to avoid HTTP/2 protocol errors on some servers
    // --retry: ride out transient download failures (curl honours Retry-After)
    run('curl', ['--http1.1', '-sS', '-L', '-f', '--retry', '5', '--retry-delay', '10', '-o', outFile, url]);
    return;
  } catch (e) {
    // Fallback to powershell on Windows
    if (process.platform === 'win32') {
      cp.execSync(
        `powershell -Command "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; Invoke-WebRequest -UseBasicParsing -Uri '${url}' -OutFile '${outFile.replace(/'/g, "''")}'"`,
        { stdio: 'inherit' }
      );
      return;
    }
    throw e;
  }
}

function unzip(zipFile, outDir) {
  ensureDir(outDir);
  if (process.platform === 'win32') {
    // Windows' own bsdtar reads zip. Expand-Archive breaks when Windows PowerShell
    // loads pwsh 7's Archive module (windows-2022, Nov 2026), and a Git tar on
    // PATH cannot read zip, so call System32's copy by path.
    const tar = path.join(process.env.SystemRoot || 'C:\\Windows', 'System32', 'tar.exe');
    run(tar, ['-xf', zipFile, '-C', outDir]);
  } else {
    // macOS has unzip by default
    run('unzip', ['-o', zipFile, '-d', outDir]);
  }
}

function chmodx(p) {
  try { if (process.platform !== 'win32') fs.chmodSync(p, 0o755); } catch (_) {}
}

// Aliases and copies are what Tauri packages, so failing to point them at the
// verified binaries is fatal.
function ensureSymlink(target, link) {
  try {
    fs.rmSync(link, { force: true });
    fs.symlinkSync(path.basename(target), link);
  } catch (err) {
    fail(`Failed to create symlink ${link}: ${err}`);
  }
}

function ensureCopy(src, dst) {
  try { fs.copyFileSync(src, dst); } catch (err) {
    fail(`Failed to create copy ${dst}: ${err}`);
  }
}

function fail(msg) {
  console.error(`\n[ensure-ffmpeg-sidecar] ${msg}\n`);
  process.exit(1);
}

function cleanupTmp(tmpDir) {
  try {
    if (tmpDir && fs.existsSync(tmpDir)) {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  } catch (err) {
    console.warn(`[ensure-ffmpeg-sidecar] Failed to cleanup temp dir ${tmpDir}: ${err.message}`);
  }
}

function sha256File(file) {
  const buf = fs.readFileSync(file);
  return crypto.createHash('sha256').update(buf).digest('hex');
}

function verifyChecksum(file, expected, label) {
  if (!/^[0-9a-f]{64}$/i.test(expected || '')) {
    fail(`Missing or malformed SHA256 for ${label}; refusing to install an unverified binary.`);
  }
  const actual = sha256File(file);
  if (actual.toLowerCase() !== expected.toLowerCase()) {
    fail(`${label} checksum mismatch. Expected ${expected}, got ${actual}`);
  }
  console.log(`[ensure-ffmpeg-sidecar] Verified ${label} SHA256: ${actual}`);
}

const TAURI_CONFIGS = [
  'src-tauri/tauri.conf.json',
  'src-tauri/tauri.windows.conf.json',
];

const OBSOLETE_WINDOWS_DOUBLE_EXTENSION_COPIES = [
  'ffmpeg.exe-x86_64-pc-windows-msvc.exe',
  'ffprobe.exe-x86_64-pc-windows-msvc.exe',
];

function assertExtensionlessExternalBins() {
  const offenders = [];

  for (const config of TAURI_CONFIGS) {
    const configPath = path.resolve(__dirname, '..', config);
    if (!fs.existsSync(configPath)) continue;

    let parsed;
    try {
      parsed = JSON.parse(fs.readFileSync(configPath, 'utf8'));
    } catch (err) {
      fail(`Failed to parse ${config}: ${err.message}`);
    }

    for (const entry of parsed.bundle?.externalBin ?? []) {
      if (path.win32.basename(entry).toLowerCase().endsWith('.exe')) {
        offenders.push(`${config}: ${entry}`);
      }
    }
  }

  if (offenders.length > 0) {
    fail(
      'Tauri externalBin entries must be extensionless. ' +
        'Tauri appends the target triple and platform extension itself; .exe entries package as .exe.exe on Windows.\n' +
        offenders.join('\n')
    );
  }
}

function removeObsoleteDoubleExtensionCopies(distDir) {
  for (const file of OBSOLETE_WINDOWS_DOUBLE_EXTENSION_COPIES) {
    const obsoletePath = path.join(distDir, file);
    if (fs.existsSync(obsoletePath)) {
      fs.rmSync(obsoletePath, { force: true });
      console.log(`[ensure-ffmpeg-sidecar] Removed obsolete double-extension sidecar copy: ${file}`);
    }
  }
}


(function main() {
  const distDir = path.resolve(__dirname, '..', 'sidecar', 'ffmpeg', 'dist');
  ensureDir(distDir);
  assertExtensionlessExternalBins();
  removeObsoleteDoubleExtensionCopies(distDir);

  const isMac = process.platform === 'darwin';
  const isWin = process.platform === 'win32';

  if (isMac) {
    if (process.arch !== 'arm64') {
      console.log('[ensure-ffmpeg-sidecar] Intel Mac detected - will download binaries for both architectures.');
    }
    const ffmpegDst = path.join(distDir, 'ffmpeg');
    const ffprobeDst = path.join(distDir, 'ffprobe');
    const ffmpegX64Dst = path.join(distDir, 'ffmpeg-x86_64-apple-darwin');
    const ffprobeX64Dst = path.join(distDir, 'ffprobe-x86_64-apple-darwin');
    const macFfmpegBinSha = process.env.FFMPEG_MAC_BIN_SHA256 || '992c6457adb4f79c0ee51dd4fed002b236692c013bf355f91039ce822c130bdf';
    const macFfprobeBinSha = process.env.FFPROBE_MAC_BIN_SHA256 || '18849ebcca51c0d0a97ed0baae6e56492506fbda9578cecc67ae13f3f0265a3a';
    // Pinned macOS Intel 9.0.1 from Martin Riedl's build server (override via env if needed)
    const ffmpegX64Url = process.env.FFMPEG_MAC_X64_URL || 'https://ffmpeg.martin-riedl.de/download/macos/amd64/1787081194_9.0.1/ffmpeg.zip';
    const ffprobeX64Url = process.env.FFPROBE_MAC_X64_URL || 'https://ffmpeg.martin-riedl.de/download/macos/amd64/1787081194_9.0.1/ffprobe.zip';
    const macX64FfmpegBinSha = process.env.FFMPEG_MAC_X64_BIN_SHA256 || '56f4a0478fff60fa549ab7aa03759d7ab116dadcdf63dba4d466ebfba1280b2f';
    const macX64FfprobeBinSha = process.env.FFPROBE_MAC_X64_BIN_SHA256 || 'dd287b051b569382fe32eb73003b04035d416bccfa30148c140e35636cd3a1d8';

    // Check if ARM64 binaries exist
    const arm64Present = fs.existsSync(ffmpegDst) && fs.existsSync(ffprobeDst);
    if (arm64Present) {
      // Revalidate restored/cached binaries before allowing the early-return paths below.
      verifyChecksum(ffmpegDst, macFfmpegBinSha, 'macOS ffmpeg (binary)');
      verifyChecksum(ffprobeDst, macFfprobeBinSha, 'macOS ffprobe (binary)');
    }
    // Check if x86_64 binaries exist
    const x64Present = fs.existsSync(ffmpegX64Dst) && fs.existsSync(ffprobeX64Dst);
    if (x64Present) {
      // Revalidate restored/cached x86_64 binaries like the arm64 pair above.
      verifyChecksum(ffmpegX64Dst, macX64FfmpegBinSha, 'macOS x86_64 ffmpeg (binary)');
      verifyChecksum(ffprobeX64Dst, macX64FfprobeBinSha, 'macOS x86_64 ffprobe (binary)');
    }
    if (arm64Present && x64Present) {
      // Both architectures present - ensure symlinks and exit
      ensureSymlink(ffmpegDst, path.join(distDir, 'ffmpeg-aarch64-apple-darwin'));
      ensureSymlink(ffprobeDst, path.join(distDir, 'ffprobe-aarch64-apple-darwin'));
      console.log('[ensure-ffmpeg-sidecar] ffmpeg/ffprobe sidecars present for both architectures.');
      return;
    }

    if (arm64Present && !x64Present) {
      // ARM64 present but x86_64 missing - download x86_64 only
      ensureSymlink(ffmpegDst, path.join(distDir, 'ffmpeg-aarch64-apple-darwin'));
      ensureSymlink(ffprobeDst, path.join(distDir, 'ffprobe-aarch64-apple-darwin'));
      console.log('[ensure-ffmpeg-sidecar] ARM64 binaries present, downloading x86_64...');

      const tmpX64 = fs.mkdtempSync(path.join(os.tmpdir(), 'fftools-x64-'));

      try {
        download(ffmpegX64Url, path.join(tmpX64, 'ffmpeg.zip'));
        download(ffprobeX64Url, path.join(tmpX64, 'ffprobe.zip'));
        unzip(path.join(tmpX64, 'ffmpeg.zip'), tmpX64);
        unzip(path.join(tmpX64, 'ffprobe.zip'), tmpX64);

        if (fs.existsSync(path.join(tmpX64, 'ffmpeg')) && fs.existsSync(path.join(tmpX64, 'ffprobe'))) {
          verifyChecksum(path.join(tmpX64, 'ffmpeg'), macX64FfmpegBinSha, 'macOS x86_64 ffmpeg (binary)');
          verifyChecksum(path.join(tmpX64, 'ffprobe'), macX64FfprobeBinSha, 'macOS x86_64 ffprobe (binary)');
          fs.copyFileSync(path.join(tmpX64, 'ffmpeg'), ffmpegX64Dst); chmodx(ffmpegX64Dst);
          fs.copyFileSync(path.join(tmpX64, 'ffprobe'), ffprobeX64Dst); chmodx(ffprobeX64Dst);
          console.log('[ensure-ffmpeg-sidecar] Installed x86_64 binaries for Intel Mac support.');
        }
      } catch (err) {
        console.warn(`[ensure-ffmpeg-sidecar] Failed to download x86_64: ${err.message}`);
      } finally {
        cleanupTmp(tmpX64);
      }
      return;
    }

    // Pinned macOS Apple Silicon 8.0 from Martin Riedl's build server (OSXExperts.NET's
    // 8.0 archives are gone; override via env if needed)
    const ffmpegZipUrl = process.env.FFMPEG_MAC_URL || 'https://ffmpeg.martin-riedl.de/download/macos/arm64/1756401489_8.0/ffmpeg.zip';
    const ffprobeZipUrl = process.env.FFPROBE_MAC_URL || 'https://ffmpeg.martin-riedl.de/download/macos/arm64/1756401489_8.0/ffprobe.zip';

    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'fftools-'));
    try {
      const ffmpegZip = path.join(tmp, 'ffmpeg.zip');
      const ffprobeZip = path.join(tmp, 'ffprobe.zip');
      download(ffmpegZipUrl, ffmpegZip);
      download(ffprobeZipUrl, ffprobeZip);
      const outFfmpeg = path.join(tmp, 'ffmpeg');
      const outFfprobe = path.join(tmp, 'ffprobe');
      unzip(ffmpegZip, tmp);
      unzip(ffprobeZip, tmp);

      // Each zip contains a single binary named ffmpeg/ffprobe at tmp
      if (!fs.existsSync(outFfmpeg) || !fs.existsSync(outFfprobe)) {
        fail('Downloaded archives did not contain expected ffmpeg/ffprobe binaries.');
      }
      // Verify checksums against extracted binaries (provider publishes hashes for binaries)
      verifyChecksum(outFfmpeg, macFfmpegBinSha, 'macOS ffmpeg (binary)');
      verifyChecksum(outFfprobe, macFfprobeBinSha, 'macOS ffprobe (binary)');
      fs.copyFileSync(outFfmpeg, ffmpegDst); chmodx(ffmpegDst);
      fs.copyFileSync(outFfprobe, ffprobeDst); chmodx(ffprobeDst);

      ensureSymlink(ffmpegDst, path.join(distDir, 'ffmpeg-aarch64-apple-darwin'));
      ensureSymlink(ffprobeDst, path.join(distDir, 'ffprobe-aarch64-apple-darwin'));
      console.log('[ensure-ffmpeg-sidecar] Installed macOS ARM64 sidecar binaries by download.');
    } finally {
      cleanupTmp(tmp);
    }

    // Also download Intel x86_64 binaries for universal build support
    // Using pinned Martin Riedl 9.0.1 artifacts (evermeet.cx rate-limits CI with HTTP 429)
    if (!fs.existsSync(ffmpegX64Dst) || !fs.existsSync(ffprobeX64Dst)) {
      console.log('[ensure-ffmpeg-sidecar] Downloading Intel x86_64 binaries for universal support...');

      const tmpX64 = fs.mkdtempSync(path.join(os.tmpdir(), 'fftools-x64-'));
      const ffmpegX64Zip = path.join(tmpX64, 'ffmpeg.zip');
      const ffprobeX64Zip = path.join(tmpX64, 'ffprobe.zip');

      try {
        download(ffmpegX64Url, ffmpegX64Zip);
        download(ffprobeX64Url, ffprobeX64Zip);
        unzip(ffmpegX64Zip, tmpX64);
        unzip(ffprobeX64Zip, tmpX64);

        const outFfmpegX64 = path.join(tmpX64, 'ffmpeg');
        const outFfprobeX64 = path.join(tmpX64, 'ffprobe');

        if (fs.existsSync(outFfmpegX64) && fs.existsSync(outFfprobeX64)) {
          verifyChecksum(outFfmpegX64, macX64FfmpegBinSha, 'macOS x86_64 ffmpeg (binary)');
          verifyChecksum(outFfprobeX64, macX64FfprobeBinSha, 'macOS x86_64 ffprobe (binary)');
          fs.copyFileSync(outFfmpegX64, ffmpegX64Dst); chmodx(ffmpegX64Dst);
          fs.copyFileSync(outFfprobeX64, ffprobeX64Dst); chmodx(ffprobeX64Dst);
          console.log('[ensure-ffmpeg-sidecar] Installed macOS x86_64 sidecar binaries for Intel Mac support.');
        } else {
          console.warn('[ensure-ffmpeg-sidecar] Could not extract x86_64 binaries; Intel Mac builds may fail.');
        }
      } catch (err) {
        console.warn(`[ensure-ffmpeg-sidecar] Failed to download x86_64 binaries: ${err.message}`);
        console.warn('[ensure-ffmpeg-sidecar] Intel Mac builds may fail. ARM64 binaries are still available.');
      } finally {
        cleanupTmp(tmpX64);
      }
    } else {
      console.log('[ensure-ffmpeg-sidecar] x86_64 binaries already present.');
    }

    return;
  }

  if (isWin) {
    const ffmpegDst = path.join(distDir, 'ffmpeg.exe');
    const ffprobeDst = path.join(distDir, 'ffprobe.exe');
    const winFfmpegBinSha = process.env.FFMPEG_WIN_BIN_SHA256 || '3256173f3f8bffd7df12227c68adf68025edb1832273a9530688a7bb1ed8edec';
    const winFfprobeBinSha = process.env.FFPROBE_WIN_BIN_SHA256 || 'f0d36ecbbdd3bcfac3efa078c96c7271c2e68b3810595552ac3b7f17e9a65c52';
    if (fs.existsSync(ffmpegDst) && fs.existsSync(ffprobeDst)) {
      verifyChecksum(ffmpegDst, winFfmpegBinSha, 'Windows ffmpeg.exe');
      verifyChecksum(ffprobeDst, winFfprobeBinSha, 'Windows ffprobe.exe');
      // Tauri externalBin entries are extensionless and require target-triple copies.
      ensureCopy(ffmpegDst, path.join(distDir, 'ffmpeg-x86_64-pc-windows-msvc.exe'));
      ensureCopy(ffprobeDst, path.join(distDir, 'ffprobe-x86_64-pc-windows-msvc.exe'));
      console.log('[ensure-ffmpeg-sidecar] ffmpeg/ffprobe sidecars present. Copies ensured.');
      return;
    }

    // Pinned gyan.dev essentials 9.0.2, the build 2.0.12 shipped (override via env).
    const zipUrl = process.env.FFMPEG_WIN_URL || 'https://www.gyan.dev/ffmpeg/builds/packages/ffmpeg-9.0.2-essentials_build.zip';
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'fftools-'));
    try {
      const zipFile = path.join(tmp, 'ffmpeg.zip');
      download(zipUrl, zipFile);
      // An overridden URL needs its own pinned FFMPEG_WIN_ZIP_SHA256.
      const winSha =
        process.env.FFMPEG_WIN_ZIP_SHA256 ||
        (process.env.FFMPEG_WIN_URL ? '' : '60f467265b1e312373dbcd92200c2618a74850f98d3d078e94296bb3fa2047ba');
      verifyChecksum(zipFile, winSha, 'Windows ffmpeg.zip');
      const outDir = path.join(tmp, 'out');
      unzip(zipFile, outDir);

      // Find bin folder inside extracted structure
      const entries = fs.readdirSync(outDir);
      const root = entries.find((e) => e.toLowerCase().startsWith('ffmpeg-') && fs.statSync(path.join(outDir, e)).isDirectory());
      if (!root) fail('Unexpected archive structure for Windows ffmpeg build.');
      const binDir = path.join(outDir, root, 'bin');
      const srcFfmpeg = path.join(binDir, 'ffmpeg.exe');
      const srcFfprobe = path.join(binDir, 'ffprobe.exe');
      if (!fs.existsSync(srcFfmpeg) || !fs.existsSync(srcFfprobe)) {
        fail('Downloaded Windows archive missing ffmpeg.exe/ffprobe.exe');
      }
      verifyChecksum(srcFfmpeg, winFfmpegBinSha, 'Windows ffmpeg.exe');
      verifyChecksum(srcFfprobe, winFfprobeBinSha, 'Windows ffprobe.exe');
      fs.copyFileSync(srcFfmpeg, ffmpegDst);
      fs.copyFileSync(srcFfprobe, ffprobeDst);
      ensureCopy(ffmpegDst, path.join(distDir, 'ffmpeg-x86_64-pc-windows-msvc.exe'));
      ensureCopy(ffprobeDst, path.join(distDir, 'ffprobe-x86_64-pc-windows-msvc.exe'));
      console.log('[ensure-ffmpeg-sidecar] Installed Windows sidecar binaries by download.');
    } finally {
      cleanupTmp(tmp);
    }
    return;
  }

  console.warn('[ensure-ffmpeg-sidecar] Unsupported platform for auto-install; please place binaries under sidecar/ffmpeg/dist/.');
})();
