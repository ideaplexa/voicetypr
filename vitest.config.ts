import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';
import path from 'path';

const SHARED_EXCLUDE = [
  '**/node_modules/**',
  '**/dist/**',
  '**/.worktrees/**',
  '**/agent/**',
  '**/scripts/e2e/**', // Node's test runner owns these suites.
  '**/scripts/real-speech/*.test.mjs', // Real-speech tooling suites use node:test, not Vitest.
  '**/scripts/**/*.test.cjs', // Packaging suites use node:test, not Vitest.
  'sidecar/local-polish/*.test.mjs',
  'scripts/rc-check/*.test.mjs',
];

// Pure TypeScript / Node unit & contract tests that do not touch DOM, React,
// CSS, or Tauri IPC mocks. Running them in a lightweight `node` project avoids
// booting jsdom and importing @testing-library/jest-dom + setup.ts per file.
const PURE_NODE_TESTS = [
  'src/components/RecordingPill.css.test.ts',
  'src/components/app/mainNavigation.test.ts',
  'src/components/insights/stats.test.ts',
  'src/components/onboarding/placeExits.test.ts',
  'src/components/polish/currentModelFor.test.ts',
  'src/components/polish/fastPathDefaults.test.ts',
  'src/components/polish/nativeProvider.test.ts',
  'src/components/polish/providerRowShared.test.ts',
  'src/components/sections/models/modelOptionRules.test.ts',
  'src/components/sections/polish/indic-disclosure.test.ts',
  'src/lib/__tests__/dictionary-validation.test.ts',
  'src/lib/appDisplayName.test.ts',
  'src/lib/__tests__/primary-shortcut.test.ts',
  'src/lib/__tests__/shortcut-display.test.ts',
  'src/lib/__tests__/shortcut-key-caps.test.ts',
  'src/lib/__tests__/theme-contrast.test.ts',
  'src/lib/cloudProviders.test.ts',
  'src/lib/first-week.test.ts',
  'src/lib/friendlyErrors.test.ts',
  'src/lib/gpu-sidecar-log-privacy.test.ts',
  'src/lib/home-needs.test.ts',
  'src/lib/kept-delivery.test.ts',
  'src/lib/keyboard-normalizer.test.ts',
  'src/lib/logger.test.ts',
  'src/lib/model-status.test.ts',
  'src/lib/observability-review.test.ts',
  'src/lib/observability.test.ts',
  'src/lib/polish-ready.test.ts',
  'src/lib/recording-audio-setting.test.ts',
  'src/lib/recording-log-privacy.test.ts',
  'src/lib/recording-system-contracts.test.ts',
  'src/lib/releaseNotes.test.ts',
  'src/lib/windows-device-events.test.ts',
  'src/pill/contracts.test.ts',
  'src/pill/feedback-fit.test.ts',
  'src/pill/island.test.ts',
  'src/pill/perf.test.ts',
  'src/pill/retirement.test.ts',
  'src/pill/shape.test.ts',
  'src/pill/spring.test.ts',
  'src/pill/wave.test.ts',
  'src/release-workflow.test.ts',
  'src/test/tauri-dev-config.test.ts',
  'src/types/ai.test.ts',
  'src/types/writing.test.ts',
  'src/utils/crashReport.test.ts',
  'src/utils/keyring.test.ts',
];

const resolve = {
  alias: {
    '@': path.resolve(__dirname, './src'),
  },
};

export default defineConfig({
  resolve,
  test: {
    projects: [
      {
        resolve,
        test: {
          name: 'node',
          globals: true,
          environment: 'node',
          pool: 'threads',
          css: false,
          include: PURE_NODE_TESTS,
          exclude: SHARED_EXCLUDE,
        },
      },
      {
        plugins: [react()],
        resolve,
        test: {
          name: 'jsdom',
          globals: true,
          environment: 'jsdom',
          // Reuses workers with a fresh VM context per file: same isolation, about half
          // the CPU of booting a process and jsdom for every file.
          pool: 'vmThreads',
          setupFiles: ['./src/test/pre-setup.ts', './src/test/setup.ts'],
          css: true,
          exclude: [...SHARED_EXCLUDE, ...PURE_NODE_TESTS],
        },
      },
    ],
  },
});
