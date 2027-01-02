import fs from 'node:fs';
import { pathToFileURL } from 'node:url';

const FAST_PATH_PREFIXES = ['.github/', 'docs/', 'plans/'];
const MARKDOWN_DOCUMENTATION = /\.md$/i;
const FRONTEND_ONLY_PREFIXES = ['apps/site/', 'public/', 'src/'];
// Frontend files embedded directly by Rust tests (include_str!) must still run native checks.
const NATIVE_EMBEDDED_FRONTEND_FILES = new Set([
  'src/components/AppShell.tsx',
  'src/components/Sidebar.tsx',
  'src/components/sections/models/cloudDelivery.json',
]);
const FRONTEND_ONLY_FILES = [
  'components.json',
  'index.html',
  'pill.html',
  'toast.html',
  'tsconfig.json',
  'tsconfig.node.json',
  'vite.config.ts',
  'vitest.config.ts',
  '.oxfmtrc.json',
  '.oxlintrc.json',
];

const ROOT_MANIFESTS = new Set(['package.json', 'pnpm-lock.yaml']);
const NATIVE_ONLY_PREFIXES = [
  'src-tauri/',
  'sidecar/',
  'tools/rust-speech-cpu/',
  'transcript-text/',
  'vulkan-device-select/',
];

// Files embedded via include_str! or #[path] in Rust code built on macOS and Windows.
const CROSS_PLATFORM_EMBEDDED_NATIVE_FILES = new Set([
  'sidecar/whisper-vulkan/src/main.rs',
  'sidecar/whisper-vulkan/src/decode.rs',
  'sidecar/whisper-vulkan/src/gaps.rs',
  'sidecar/parakeet-swift/Sources/main.swift',
  'src-tauri/tauri.windows.conf.json',
  'src-tauri/windows/installer-hooks.nsh',
  'scripts/check-windows-install.ps1',
]);

const WINDOWS_ONLY_PREFIXES = [
  'src-tauri/windows/',
  'sidecar/whisper-vulkan/',
  'transcript-text/',
  'vulkan-device-select/',
  'scripts/windows-',
  'scripts/check-windows-',
  'scripts/stage-windows-',
];
const WINDOWS_ONLY_FILES = new Set([
  'src-tauri/run-tests.ps1',
  'scripts/return-probe-rows.ps1',
  'scripts/build-msix-store.ps1',
  'scripts/measure-own-parakeet-installer.ps1',
]);

const MACOS_ONLY_PREFIXES = [
  'sidecar/parakeet-swift/',
  'src-tauri/macos/',
  'scripts/check-macos-',
];
const MACOS_ONLY_PATTERNS = [
  /^scripts\/parakeet-sidecar-build[^/]*$/,
  /^scripts\/build-parakeet-sidecar[^/]*$/,
  /^scripts\/notarize[^/]*$/,
];

// Any src-tauri/ file outside src-tauri/src/ and src-tauri/run-tests.ps1 (e.g.
// .cargo/, cmake/, vendor/, crates/, models/, Cargo.toml, build.rs, tauri*.conf.json)
// can affect native compilation, packaging, or CPU baseline and runs full bundle/SDE checks.
const BUILD_OR_TOOLCHAIN_PREFIXES = [
  '.cargo/',
  'src-tauri/.cargo/',
  'src-tauri/cmake/',
  'src-tauri/vendor/',
  'src-tauri/crates/',
  'src-tauri/models/',
];

const MACOS_BUNDLE_PREFIXES = [
  ...BUILD_OR_TOOLCHAIN_PREFIXES,
  'sidecar/local-polish/',
  'sidecar/parakeet-swift/',
  'src-tauri/capabilities/',
  'src-tauri/icons/',
  'src-tauri/entitlements',
];
const MACOS_BUNDLE_FILES = new Set([
  'src-tauri/Cargo.toml',
  'src-tauri/Cargo.lock',
  'src-tauri/build.rs',
  'package.json',
  'pnpm-lock.yaml',
  'scripts/check-cpu-baseline.sh',
]);
const MACOS_BUNDLE_PATTERNS = [
  /^src-tauri\/tauri\.conf\.json$/,
  /^src-tauri\/tauri\.macos[^/]*\.conf\.json$/,
  /^scripts\/parakeet-sidecar-build[^/]*$/,
  /^scripts\/build-parakeet-sidecar[^/]*$/,
];

const WINDOWS_BUNDLE_PREFIXES = [
  ...BUILD_OR_TOOLCHAIN_PREFIXES,
  'sidecar/local-polish/',
  'sidecar/whisper-vulkan/',
  'transcript-text/',
  'vulkan-device-select/',
  'src-tauri/windows/',
  'src-tauri/capabilities/',
  'src-tauri/icons/',
  'scripts/stage-windows-',
  'scripts/check-windows-',
  'scripts/windows-',
];
const WINDOWS_BUNDLE_FILES = new Set([
  'src-tauri/Cargo.toml',
  'src-tauri/Cargo.lock',
  'src-tauri/build.rs',
  'package.json',
  'pnpm-lock.yaml',
  'scripts/check-cpu-baseline.sh',
  'scripts/check-whisper-release-flags.sh',
  'scripts/return-probe-rows.ps1',
  'scripts/measure-own-parakeet-installer.ps1',
  'scripts/build-msix-store.ps1',
]);
const WINDOWS_BUNDLE_PATTERNS = [
  /^src-tauri\/tauri\.conf\.json$/,
  /^src-tauri\/tauri\.windows[^/]*\.conf\.json$/,
];

const WINDOWS_HASWELL_SDE_PREFIXES = [
  ...BUILD_OR_TOOLCHAIN_PREFIXES,
  'sidecar/whisper-vulkan/',
  'transcript-text/',
  'vulkan-device-select/',
  'src-tauri/src/whisper/',
  'src-tauri/src/transcription/',
];
const WINDOWS_HASWELL_SDE_FILES = new Set([
  'src-tauri/Cargo.toml',
  'src-tauri/Cargo.lock',
  'src-tauri/build.rs',
]);

function normalizePath(filePath) {
  return filePath.replaceAll('\\', '/').replace(/^\.\//, '');
}

function startsWithAny(filePath, prefixes) {
  return prefixes.some((prefix) => filePath.startsWith(prefix));
}

function matchesAny(filePath, patterns) {
  return patterns.some((pattern) => pattern.test(filePath));
}

export function isFrontendOnlyPath(filePath) {
  const normalized = normalizePath(filePath);
  if (NATIVE_EMBEDDED_FRONTEND_FILES.has(normalized)) return false;
  return (
    FRONTEND_ONLY_PREFIXES.some((prefix) => normalized.startsWith(prefix)) ||
    FRONTEND_ONLY_FILES.includes(normalized) ||
    isRootFrontendConfig(normalized)
  );
}

// Release reuse is narrower than everyday CI. Only accept canonical Git paths
// and known UI, copy and documentation formats. Never normalize an unsafe name.
export function isReleaseFrontendPath(filePath) {
  if (filePath === 'CHANGELOG.md' || filePath === 'README.md') return true;
  if (!filePath.split('/').every((part) => /^[\w-][\w.-]*$/.test(part))) return false;
  if (/(^|\/)(?:tsconfig|tauri\.|Cargo\.|[^/]+\.config\.|package(?:-lock)?\.json$)/i.test(filePath)) return false;
  if (/^docs\/.+\.md$/.test(filePath)) return true;
  if (!isFrontendOnlyPath(filePath) && !filePath.startsWith('docs/')) return false;
  return (
    /^src\/.+\.(?:tsx?|css)$/.test(filePath) ||
    /^src\/locales\/.+\.json$/.test(filePath) ||
    /^(?:src|public|docs)\/.+\.(?:png|jpe?g|svg|webp|gif|ico)$/.test(filePath)
  );
}

export function isReleaseBranch(ref) {
  return ref === 'refs/heads/main' || /^refs\/heads\/hotfix\/.+/.test(ref);
}

function isFrontendInput(filePath) {
  return (
    isFrontendOnlyPath(filePath) ||
    NATIVE_EMBEDDED_FRONTEND_FILES.has(filePath) ||
    ROOT_MANIFESTS.has(filePath)
  );
}

export function isWorkflowOrDocumentationPath(filePath) {
  const normalized = normalizePath(filePath);
  return (
    FAST_PATH_PREFIXES.some((prefix) => normalized.startsWith(prefix)) ||
    MARKDOWN_DOCUMENTATION.test(normalized)
  );
}

function isRootFrontendConfig(filePath) {
  return (
    /^[^/]+\.html$/i.test(filePath) ||
    /^tsconfig[^/]*\.json$/i.test(filePath) ||
    /^vite\.config\.[cm]?[jt]s$/i.test(filePath) ||
    /^vitest\.config\.[cm]?[jt]s$/i.test(filePath) ||
    /^\.ox(?:lint|fmt)rc\.json$/i.test(filePath)
  );
}

function isNativeOnlyScript(filePath) {
  return (
    isWindowsOnlyPath(filePath) ||
    isMacosOnlyPath(filePath) ||
    filePath === 'scripts/check-cpu-baseline.sh' ||
    filePath === 'scripts/check-whisper-release-flags.sh' ||
    filePath === 'scripts/check-windows-install.ps1'
  );
}

function isNativeOnlyPath(filePath) {
  return (
    startsWithAny(filePath, NATIVE_ONLY_PREFIXES) ||
    isNativeOnlyScript(filePath) ||
    CROSS_PLATFORM_EMBEDDED_NATIVE_FILES.has(filePath)
  );
}

function isKnownApplicationPath(filePath) {
  return (
    isFrontendOnlyPath(filePath) ||
    NATIVE_EMBEDDED_FRONTEND_FILES.has(filePath) ||
    ROOT_MANIFESTS.has(filePath) ||
    isNativeOnlyPath(filePath)
  );
}

function isWindowsOnlyPath(filePath) {
  if (CROSS_PLATFORM_EMBEDDED_NATIVE_FILES.has(filePath)) return false;
  return (
    startsWithAny(filePath, WINDOWS_ONLY_PREFIXES) ||
    WINDOWS_ONLY_FILES.has(filePath) ||
    /^src-tauri\/tauri\.windows[^/]*\.conf\.json$/.test(filePath)
  );
}

function isMacosOnlyPath(filePath) {
  if (CROSS_PLATFORM_EMBEDDED_NATIVE_FILES.has(filePath)) return false;
  return (
    startsWithAny(filePath, MACOS_ONLY_PREFIXES) ||
    /^src-tauri\/tauri\.macos[^/]*\.conf\.json$/.test(filePath) ||
    matchesAny(filePath, MACOS_ONLY_PATTERNS)
  );
}

function isCloudSttSourcePath(filePath) {
  return (
    filePath.startsWith('src-tauri/crates/voicetypr-cloud-stt/src/') &&
    filePath.endsWith('.rs')
  );
}

function isConservativeSrcTauriPath(filePath) {
  return (
    filePath.startsWith('src-tauri/') &&
    !filePath.startsWith('src-tauri/src/') &&
    !isCloudSttSourcePath(filePath) &&
    !filePath.startsWith('src-tauri/windows/') &&
    !filePath.startsWith('src-tauri/macos/') &&
    !filePath.startsWith('src-tauri/capabilities/') &&
    !filePath.startsWith('src-tauri/icons/') &&
    !filePath.startsWith('src-tauri/entitlements') &&
    !/^src-tauri\/tauri[^/]*\.conf\.json$/.test(filePath) &&
    filePath !== 'src-tauri/run-tests.ps1'
  );
}

function isMacosBundleInput(filePath) {
  if (isCloudSttSourcePath(filePath)) return false;
  return (
    startsWithAny(filePath, MACOS_BUNDLE_PREFIXES) ||
    MACOS_BUNDLE_FILES.has(filePath) ||
    matchesAny(filePath, MACOS_BUNDLE_PATTERNS) ||
    isConservativeSrcTauriPath(filePath)
  );
}

function isWindowsBundleInput(filePath) {
  if (isCloudSttSourcePath(filePath)) return false;
  return (
    startsWithAny(filePath, WINDOWS_BUNDLE_PREFIXES) ||
    WINDOWS_BUNDLE_FILES.has(filePath) ||
    matchesAny(filePath, WINDOWS_BUNDLE_PATTERNS) ||
    isConservativeSrcTauriPath(filePath)
  );
}

function isWindowsHaswellSdeInput(filePath) {
  if (isCloudSttSourcePath(filePath)) return false;
  return (
    startsWithAny(filePath, WINDOWS_HASWELL_SDE_PREFIXES) ||
    WINDOWS_HASWELL_SDE_FILES.has(filePath) ||
    isConservativeSrcTauriPath(filePath)
  );
}

function fullClassification(reason) {
  return {
    applicationRequired: true,
    frontendRequired: true,
    nativeRequired: true,
    rustSpeechCpuOnly: false,
    macosChecksRequired: true,
    windowsChecksRequired: true,
    macosBundleRequired: true,
    windowsBundleRequired: true,
    windowsHaswellSdeRequired: true,
    reason,
  };
}

export function classifyChangedFiles(filePaths, { releasePush = false } = {}) {
  const changedFiles = filePaths.filter((filePath) => filePath.length > 0).map(normalizePath);

  if (changedFiles.length === 0) {
    return fullClassification(
      'No changed files were detected; running application and native checks conservatively.',
    );
  }

  const applicationFiles = changedFiles.filter(
    (filePath) => !isWorkflowOrDocumentationPath(filePath),
  );

  if (applicationFiles.length > 0) {
    const unknownFiles = applicationFiles.filter((filePath) => !isKnownApplicationPath(filePath));
    if (unknownFiles.length > 0) {
      return fullClassification(
        `Unrecognized inputs changed: ${unknownFiles.join(', ')}; running the full CI suite conservatively.`,
      );
    }

    const nativeFiles = applicationFiles.filter((filePath) => !isFrontendOnlyPath(filePath));
    const nativeRequired = nativeFiles.length > 0;
    const rustSpeechCpuOnly = applicationFiles.every((filePath) =>
      filePath.startsWith('tools/rust-speech-cpu/'),
    );
    const frontendRequired = applicationFiles.some((filePath) => isFrontendInput(filePath));
    // Ordinary PR changes under src-tauri/src/** intentionally run macos-checks +
    // windows-checks without release bundles or Ivy Bridge / Haswell SDE. Packaging
    // / Tauri config changes enable the matching bundle lanes; toolchain / deps /
    // Whisper / Vulkan changes also enable Haswell SDE; push to main/release/hotfix,
    // workflow_dispatch, and full-ci always run all 5 native lanes.
    // tools/rust-speech-cpu/-only PRs run standalone Ubuntu + macOS arm64 crate checks
    // AND windows-checks (which tests Windows affinity + src-tauri app integration).
    const nativeLaneRequired = nativeRequired && !rustSpeechCpuOnly;
    const allNativeFilesAreWindowsOnly =
      nativeFiles.length > 0 && nativeFiles.every((filePath) => isWindowsOnlyPath(filePath));
    const allNativeFilesAreMacosOnly =
      nativeFiles.length > 0 && nativeFiles.every((filePath) => isMacosOnlyPath(filePath));

    return {
      applicationRequired: true,
      frontendRequired,
      nativeRequired,
      rustSpeechCpuOnly,
      macosChecksRequired: nativeLaneRequired && !allNativeFilesAreWindowsOnly,
      windowsChecksRequired:
        nativeRequired && (rustSpeechCpuOnly || !allNativeFilesAreMacosOnly),
      macosBundleRequired:
        nativeLaneRequired && nativeFiles.some((filePath) => isMacosBundleInput(filePath)),
      windowsBundleRequired:
        nativeLaneRequired && nativeFiles.some((filePath) => isWindowsBundleInput(filePath)),
      windowsHaswellSdeRequired:
        nativeLaneRequired && nativeFiles.some((filePath) => isWindowsHaswellSdeInput(filePath)),
      reason:
        nativeFiles.length > 0
          ? `Native/build inputs changed: ${nativeFiles.join(', ')}`
          : `Frontend-only inputs changed: ${applicationFiles.join(', ')}`,
    };
  }

  // A documentation-only release candidate still needs a real frontend pass.
  const frontendRequired = releasePush && changedFiles.every(isReleaseFrontendPath);
  return {
    applicationRequired: frontendRequired,
    frontendRequired,
    nativeRequired: false,
    rustSpeechCpuOnly: false,
    macosChecksRequired: false,
    windowsChecksRequired: false,
    macosBundleRequired: false,
    windowsBundleRequired: false,
    windowsHaswellSdeRequired: false,
    reason: frontendRequired ? 'Checking release documentation with the frontend.' : 'Only workflow or documentation files changed.',
  };
}

function appendOutput(name, value) {
  const outputPath = process.env.GITHUB_OUTPUT;
  if (!outputPath) return;
  fs.appendFileSync(outputPath, `${name}=${value}\n`);
}

function main() {
  const nullDelimited = process.argv.includes('--null');
  const input = fs.readFileSync(0, 'utf8');
  const filePaths = input.split(nullDelimited ? '\0' : /\r?\n/);
  const result = classifyChangedFiles(filePaths, {
    releasePush: process.env.GITHUB_EVENT_NAME === 'push' && isReleaseBranch(process.env.GITHUB_REF),
  });

  appendOutput('application_required', String(result.applicationRequired));
  appendOutput('frontend_required', String(result.frontendRequired));
  appendOutput('native_required', String(result.nativeRequired));
  appendOutput('rust_speech_cpu_only', String(result.rustSpeechCpuOnly));
  appendOutput('macos_checks_required', String(result.macosChecksRequired));
  appendOutput('windows_checks_required', String(result.windowsChecksRequired));
  appendOutput('macos_bundle_required', String(result.macosBundleRequired));
  appendOutput('windows_bundle_required', String(result.windowsBundleRequired));
  appendOutput('windows_haswell_sde_required', String(result.windowsHaswellSdeRequired));
  console.log(result.reason);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main();
}
