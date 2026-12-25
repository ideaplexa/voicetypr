import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';
import path from 'path';

export default defineConfig({
  plugins: [react()],
  test: {
    globals: true,
    environment: 'jsdom',
    // Reuses workers with a fresh VM context per file: same isolation, about half
    // the CPU of booting a process and jsdom for every file.
    pool: 'vmThreads',
    setupFiles: ['./src/test/pre-setup.ts', './src/test/setup.ts'],
    css: true,
    exclude: [
      '**/node_modules/**',
      '**/dist/**',
      '**/.worktrees/**',
      '**/agent/**',
      '**/scripts/e2e/**', // Node's test runner owns these suites.
      '**/scripts/real-speech/*.test.mjs', // Real-speech tooling suites use node:test, not Vitest.
      '**/scripts/**/*.test.cjs', // Packaging suites use node:test, not Vitest.
      'sidecar/local-polish/*.test.mjs',
      'scripts/rc-check/*.test.mjs',
    ],
  },
  resolve: {
    alias: {
      '@': path.resolve(__dirname, './src'),
    },
  },
});
