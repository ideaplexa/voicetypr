import fs from 'node:fs';

const FAST_PATH_PREFIXES = ['.github/', 'docs/', 'plans/'];
const MARKDOWN_DOCUMENTATION = /\.md$/i;
const FRONTEND_ONLY_PREFIXES = ['apps/site/', 'public/', 'src/'];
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

const MACOS_BUNDLE_PREFIXES = [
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
  /^src-tauri\/tauri[^/]*\.conf\.json$/,
  /^scripts\/parakeet-sidecar-build[^/]*$/,
  /^scripts\/build-parakeet-sidecar[^/]*$/,
];

const WINDOWS_BUNDLE_PREFIXES = [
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
const WINDOWS_BUNDLE_PATTERNS = [/^src-tauri\/tauri[^/]*\.conf\.json$/];

const WINDOWS_HASWELL_SDE_PREFIXES = [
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
  return (
    FRONTEND_ONLY_PREFIXES.some((prefix) => normalized.startsWith(prefix)) ||
    FRONTEND_ONLY_FILES.includes(normalized) ||
    isRootFrontendConfig(normalized)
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
    filePath === 'scripts/check-whisper-release-flags.sh'
  );
}

function isNativeOnlyPath(filePath) {
  return startsWithAny(filePath, NATIVE_ONLY_PREFIXES) || isNativeOnlyScript(filePath);
}

function isKnownApplicationPath(filePath) {
  return (
    isFrontendOnlyPath(filePath) || ROOT_MANIFESTS.has(filePath) || isNativeOnlyPath(filePath)
  );
}

function isWindowsOnlyPath(filePath) {
  return (
    startsWithAny(filePath, WINDOWS_ONLY_PREFIXES) ||
    WINDOWS_ONLY_FILES.has(filePath) ||
    /^src-tauri\/tauri\.windows[^/]*\.conf\.json$/.test(filePath)
  );
}

function isMacosOnlyPath(filePath) {
  return (
    startsWithAny(filePath, MACOS_ONLY_PREFIXES) ||
    /^src-tauri\/tauri\.macos[^/]*\.conf\.json$/.test(filePath) ||
    matchesAny(filePath, MACOS_ONLY_PATTERNS)
  );
}

function isMacosBundleInput(filePath) {
  return (
    startsWithAny(filePath, MACOS_BUNDLE_PREFIXES) ||
    MACOS_BUNDLE_FILES.has(filePath) ||
    matchesAny(filePath, MACOS_BUNDLE_PATTERNS)
  );
}

function isWindowsBundleInput(filePath) {
  return (
    startsWithAny(filePath, WINDOWS_BUNDLE_PREFIXES) ||
    WINDOWS_BUNDLE_FILES.has(filePath) ||
    matchesAny(filePath, WINDOWS_BUNDLE_PATTERNS)
  );
}

function isWindowsHaswellSdeInput(filePath) {
  return (
    startsWithAny(filePath, WINDOWS_HASWELL_SDE_PREFIXES) ||
    WINDOWS_HASWELL_SDE_FILES.has(filePath)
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

export function classifyChangedFiles(filePaths) {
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
    const frontendRequired = applicationFiles.some(
      (filePath) => isFrontendOnlyPath(filePath) || ROOT_MANIFESTS.has(filePath),
    );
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
      windowsChecksRequired: nativeLaneRequired && !allNativeFilesAreMacosOnly,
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

  return {
    applicationRequired: false,
    frontendRequired: false,
    nativeRequired: false,
    rustSpeechCpuOnly: false,
    macosChecksRequired: false,
    windowsChecksRequired: false,
    macosBundleRequired: false,
    windowsBundleRequired: false,
    windowsHaswellSdeRequired: false,
    reason: 'Only workflow or documentation files changed.',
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
  const result = classifyChangedFiles(filePaths);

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

if (import.meta.url === `file://${process.argv[1]}`) {
  main();
}
