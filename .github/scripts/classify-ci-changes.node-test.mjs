import assert from 'node:assert/strict';
import { describe, it } from 'node:test';

import {
  classifyChangedFiles,
  isFrontendOnlyPath,
  isWorkflowOrDocumentationPath,
} from './classify-ci-changes.mjs';

const NO_NATIVE_LANES = {
  macosChecksRequired: false,
  windowsChecksRequired: false,
  macosBundleRequired: false,
  windowsBundleRequired: false,
  windowsHaswellSdeRequired: false,
};

function assertLanes(result, expected) {
  for (const [name, value] of Object.entries({ ...NO_NATIVE_LANES, ...expected })) {
    assert.equal(result[name], value, name);
  }
}

describe('CI change classification', () => {
  it('recognizes workflow paths and Markdown documentation anywhere', () => {
    for (const filePath of [
      '.github/workflows/release.yml',
      '.github/scripts/release-tool.mjs',
      'plans/042-release-workflow-speed.md',
      'docs/release.md',
      'README.md',
      'CHANGELOG.md',
      'scripts/README.md',
      'sidecar/parakeet-swift/README.md',
    ]) {
      assert.equal(isWorkflowOrDocumentationPath(filePath), true, filePath);
    }
  });

  it('separates frontend-only paths from native and packaging inputs', () => {
    for (const filePath of [
      'src/App.tsx',
      'public/logo.png',
      'apps/site/src/app.tsx',
      'vite.config.ts',
      'ui-preview.html',
    ]) {
      assert.equal(isFrontendOnlyPath(filePath), true, filePath);
      const result = classifyChangedFiles(['README.md', filePath]);
      assert.equal(result.applicationRequired, true, filePath);
      assert.equal(result.nativeRequired, false, filePath);
    }

    for (const filePath of [
      'src-tauri/src/lib.rs',
      'sidecar/parakeet-swift/Package.swift',
      'scripts/build-msix-store.ps1',
      'package.json',
      'pnpm-lock.yaml',
    ]) {
      const result = classifyChangedFiles(['.github/workflows/ci.yml', filePath]);
      assert.equal(result.applicationRequired, true, filePath);
      assert.equal(result.nativeRequired, true, filePath);
    }
  });

  it('uses the fast path only when every changed path is workflow or documentation', () => {
    const result = classifyChangedFiles([
      '.github/workflows/ci.yml',
      '.github/scripts/classify-ci-changes.mjs',
      'plans/042-release-workflow-speed.md',
    ]);

    assert.equal(result.applicationRequired, false);
    assert.equal(result.frontendRequired, false);
    assert.equal(result.nativeRequired, false);
    assert.equal(result.rustSpeechCpuOnly, false);
    assertLanes(result, NO_NATIVE_LANES);
  });

  it('runs only the frontend lane for frontend-only changes', () => {
    const result = classifyChangedFiles(['src/App.tsx', 'public/logo.png']);

    assert.equal(result.applicationRequired, true);
    assert.equal(result.frontendRequired, true);
    assert.equal(result.nativeRequired, false);
    assert.equal(result.rustSpeechCpuOnly, false);
    assertLanes(result, NO_NATIVE_LANES);
  });

  it('treats root manifests as shared frontend inputs', () => {
    for (const filePath of ['package.json', 'pnpm-lock.yaml']) {
      const result = classifyChangedFiles([filePath]);
      assert.equal(result.frontendRequired, true, filePath);
      assert.equal(result.nativeRequired, true, filePath);
    }

    assertLanes(classifyChangedFiles(['package.json']), {
      macosChecksRequired: true,
      windowsChecksRequired: true,
      macosBundleRequired: true,
      windowsBundleRequired: true,
    });
  });

  it('runs the full suite conservatively for unknown application files', () => {
    for (const filePath of ['untracked-root-file', 'rust-toolchain.toml', 'scripts/dev-tauri.cjs']) {
      const result = classifyChangedFiles([filePath]);
      assert.equal(result.applicationRequired, true, filePath);
      assert.equal(result.frontendRequired, true, filePath);
      assert.equal(result.nativeRequired, true, filePath);
      assert.equal(result.rustSpeechCpuOnly, false, filePath);
      assertLanes(result, {
        macosChecksRequired: true,
        windowsChecksRequired: true,
        macosBundleRequired: true,
        windowsBundleRequired: true,
        windowsHaswellSdeRequired: true,
      });
    }
  });

  it('detects tools/rust-speech-cpu-only changes and runs Ubuntu + macOS ARM64 + Windows app checks', () => {
    const result = classifyChangedFiles([
      'tools/rust-speech-cpu/src/lib.rs',
      'tools/rust-speech-cpu/Cargo.toml',
    ]);

    assert.equal(result.applicationRequired, true);
    assert.equal(result.frontendRequired, false);
    assert.equal(result.nativeRequired, true);
    assert.equal(result.rustSpeechCpuOnly, true);
    assertLanes(result, {
      macosChecksRequired: false,
      windowsChecksRequired: true,
      macosBundleRequired: false,
      windowsBundleRequired: false,
      windowsHaswellSdeRequired: false,
    });

    const mixed = classifyChangedFiles([
      'tools/rust-speech-cpu/src/lib.rs',
      'src-tauri/src/lib.rs',
    ]);
    assert.equal(mixed.rustSpeechCpuOnly, false);
    assertLanes(mixed, {
      macosChecksRequired: true,
      windowsChecksRequired: true,
    });
  });

  it('detects macOS-only Swift and configuration inputs', () => {
    const swift = classifyChangedFiles(['sidecar/parakeet-swift/Package.swift']);
    assert.equal(swift.frontendRequired, false);
    assertLanes(swift, {
      macosChecksRequired: true,
      windowsChecksRequired: false,
      macosBundleRequired: true,
      windowsBundleRequired: false,
    });

    // Embedded via include_str! in unconditional Rust tests -> runs both platform checks.
    const swiftMain = classifyChangedFiles(['sidecar/parakeet-swift/Sources/main.swift']);
    assert.equal(swiftMain.frontendRequired, false);
    assertLanes(swiftMain, {
      macosChecksRequired: true,
      windowsChecksRequired: true,
      macosBundleRequired: true,
      windowsBundleRequired: false,
    });

    const config = classifyChangedFiles(['src-tauri/tauri.macos.conf.json']);
    assertLanes(config, {
      macosChecksRequired: true,
      windowsChecksRequired: false,
      macosBundleRequired: true,
      windowsBundleRequired: false,
    });
  });

  it('detects Windows-only script, Vulkan, and configuration inputs', () => {
    const script = classifyChangedFiles(['scripts/windows-hotkey-smoke.ps1']);
    assert.equal(script.frontendRequired, false);
    assertLanes(script, {
      macosChecksRequired: false,
      windowsChecksRequired: true,
      macosBundleRequired: false,
      windowsBundleRequired: true,
    });

    const vulkan = classifyChangedFiles(['sidecar/whisper-vulkan/CMakeLists.txt']);
    assertLanes(vulkan, {
      macosChecksRequired: false,
      windowsChecksRequired: true,
      macosBundleRequired: false,
      windowsBundleRequired: true,
      windowsHaswellSdeRequired: true,
    });

    // Embedded via include_str! in unconditional Rust tests -> runs both platform checks.
    for (const embeddedVulkan of [
      'sidecar/whisper-vulkan/src/main.rs',
      'sidecar/whisper-vulkan/src/decode.rs',
      'sidecar/whisper-vulkan/src/gaps.rs',
    ]) {
      const vulkanEmbedded = classifyChangedFiles([embeddedVulkan]);
      assertLanes(vulkanEmbedded, {
        macosChecksRequired: true,
        windowsChecksRequired: true,
        macosBundleRequired: false,
        windowsBundleRequired: true,
        windowsHaswellSdeRequired: true,
      });
    }

    const windowsConf = classifyChangedFiles(['src-tauri/tauri.windows.conf.json']);
    assertLanes(windowsConf, {
      macosChecksRequired: true,
      windowsChecksRequired: true,
      macosBundleRequired: false,
      windowsBundleRequired: true,
    });

    const config = classifyChangedFiles(['src-tauri/tauri.windows.local-polish.conf.json']);
    assertLanes(config, {
      macosChecksRequired: false,
      windowsChecksRequired: true,
      macosBundleRequired: false,
      windowsBundleRequired: true,
    });
  });

  it('requires native checks for frontend files embedded via include_str! in Rust tests', () => {
    assert.equal(isFrontendOnlyPath('src/components/AppShell.tsx'), false);
    const result = classifyChangedFiles(['src/components/AppShell.tsx']);
    assert.equal(result.applicationRequired, true);
    assert.equal(result.frontendRequired, true);
    assert.equal(result.nativeRequired, true);
    assertLanes(result, {
      macosChecksRequired: true,
      windowsChecksRequired: true,
      macosBundleRequired: false,
      windowsBundleRequired: false,
      windowsHaswellSdeRequired: false,
    });
  });

  it('runs bundles and Haswell SDE for toolchain, cmake, vendor, and crate config inputs', () => {
    for (const filePath of [
      '.cargo/config.toml',
      'src-tauri/.cargo/config.toml',
      'src-tauri/cmake/whisper-eager-v1.cmake',
      'src-tauri/vendor/tauri-plugin-store/Cargo.toml',
      'src-tauri/crates/voicetypr-speech/src/lib.rs',
      'src-tauri/models/silero/provenance.json',
    ]) {
      const result = classifyChangedFiles([filePath]);
      assertLanes(result, {
        macosChecksRequired: true,
        windowsChecksRequired: true,
        macosBundleRequired: true,
        windowsBundleRequired: true,
        windowsHaswellSdeRequired: true,
      });
    }
  });

  it('runs checks only for ordinary voicetypr-cloud-stt source edits, keeping manifest/lockfile conservative', () => {
    const sourceOnly = classifyChangedFiles([
      'src-tauri/crates/voicetypr-cloud-stt/src/deepgram.rs',
    ]);
    assert.equal(sourceOnly.frontendRequired, false);
    assert.equal(sourceOnly.nativeRequired, true);
    assertLanes(sourceOnly, {
      macosChecksRequired: true,
      windowsChecksRequired: true,
      macosBundleRequired: false,
      windowsBundleRequired: false,
      windowsHaswellSdeRequired: false,
    });

    for (const files of [
      ['src-tauri/crates/voicetypr-cloud-stt/Cargo.toml'],
      ['src-tauri/crates/voicetypr-cloud-stt/src/deepgram.rs', 'src-tauri/Cargo.lock'],
    ]) {
      const result = classifyChangedFiles(files);
      assertLanes(result, {
        macosChecksRequired: true,
        windowsChecksRequired: true,
        macosBundleRequired: true,
        windowsBundleRequired: true,
        windowsHaswellSdeRequired: true,
      });
    }
  });

  it('runs checks only for an ordinary cross-platform Rust source change', () => {
    const result = classifyChangedFiles(['src-tauri/src/lib.rs']);

    assert.equal(result.frontendRequired, false);
    assert.equal(result.nativeRequired, true);
    assertLanes(result, {
      macosChecksRequired: true,
      windowsChecksRequired: true,
      macosBundleRequired: false,
      windowsBundleRequired: false,
      windowsHaswellSdeRequired: false,
    });
  });

  it('runs bundles and Haswell for dependency and build inputs', () => {
    for (const filePath of ['src-tauri/Cargo.toml', 'src-tauri/Cargo.lock', 'src-tauri/build.rs']) {
      const result = classifyChangedFiles([filePath]);
      assertLanes(result, {
        macosChecksRequired: true,
        windowsChecksRequired: true,
        macosBundleRequired: true,
        windowsBundleRequired: true,
        windowsHaswellSdeRequired: true,
      });
    }

    const tauriConfig = classifyChangedFiles(['src-tauri/tauri.conf.json']);
    assertLanes(tauriConfig, {
      macosChecksRequired: true,
      windowsChecksRequired: true,
      macosBundleRequired: true,
      windowsBundleRequired: true,
      windowsHaswellSdeRequired: false,
    });
  });

  it('runs Haswell SDE for Whisper, transcription, and Vulkan inputs', () => {
    for (const filePath of [
      'src-tauri/src/whisper/manager.rs',
      'src-tauri/src/transcription/stream.rs',
      'transcript-text/src/lib.rs',
      'vulkan-device-select/src/lib.rs',
    ]) {
      const result = classifyChangedFiles([filePath]);
      assert.equal(result.windowsHaswellSdeRequired, true, filePath);
    }
  });

  it('keeps frontend enabled for mixed frontend and Rust changes', () => {
    const result = classifyChangedFiles(['src/App.tsx', 'src-tauri/src/lib.rs']);

    assert.equal(result.frontendRequired, true);
    assert.equal(result.nativeRequired, true);
    assertLanes(result, {
      macosChecksRequired: true,
      windowsChecksRequired: true,
      macosBundleRequired: false,
      windowsBundleRequired: false,
      windowsHaswellSdeRequired: false,
    });
  });

  it('requires application checks for both sides of a source-to-docs rename', () => {
    assert.equal(
      classifyChangedFiles(['src/removed.ts', 'docs/removed.ts']).applicationRequired,
      true,
    );
  });

  it('runs the full suite conservatively when the diff is empty', () => {
    const result = classifyChangedFiles([]);
    assert.equal(result.applicationRequired, true);
    assert.equal(result.frontendRequired, true);
    assert.equal(result.nativeRequired, true);
    assert.equal(result.rustSpeechCpuOnly, false);
    assertLanes(result, {
      macosChecksRequired: true,
      windowsChecksRequired: true,
      macosBundleRequired: true,
      windowsBundleRequired: true,
      windowsHaswellSdeRequired: true,
    });
  });
});
