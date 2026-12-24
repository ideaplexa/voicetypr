import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const read = (file) => readFileSync(new URL(file, import.meta.url), 'utf8').replaceAll('\r\n', '\n');
const workflow = read('../workflows/windows-heap-diag.yml');
const script = read('../../scripts/windows-heap-diag.ps1');

test('the heap diagnostic only runs by hand, with read-only permissions', () => {
  const triggers = workflow.match(/^on:\n((?: .*\n|\n)+)/m)[1];
  assert.deepEqual(triggers.match(/^  \S+/gm), ['  workflow_dispatch:']);
  assert.match(workflow, /^permissions:\n  contents: read\n  actions: read\n\n/m);
  assert.doesNotMatch(workflow, /: write/);
});

test('memory dumps never leave the runner', () => {
  assert.doesNotMatch(workflow, /upload-artifact|actions\/cache/);
  assert.doesNotMatch(script, /upload-artifact|gh (run|release) upload/);
  const cleanup = script.slice(script.lastIndexOf('\nfinally {'));
  assert.match(cleanup, /Remove-Item -LiteralPath \$dumpDir /);
  assert.match(cleanup, /Remove-Item -LiteralPath \$work /);
});

test('the checkout is pinned and keeps no credentials', () => {
  assert.deepEqual(workflow.match(/uses: .+/g), ['uses: actions/checkout@v5']);
  assert.match(workflow, /uses: actions\/checkout@v5\n {8}with:\n {10}persist-credentials: false\n/);
});

test('all four arms run independently and the script accepts each', () => {
  assert.match(workflow, /fail-fast: false/);
  assert.match(workflow, /arm: \[control, pageheap, webview2_latest, audio_stopped\]/);
  assert.match(script, /ValidateSet\('control', 'pageheap', 'webview2_latest', 'audio_stopped'\)/);
});

test('page heap, dump settings and audio services are restored in finally', () => {
  const cleanup = script.slice(script.lastIndexOf('\nfinally {'));
  assert.match(cleanup, /Remove-Item -Path \$ifeoKey /);
  assert.match(cleanup, /Remove-Item -Path \$werKey /);
  assert.match(cleanup, /Restore-Audio/);
});
