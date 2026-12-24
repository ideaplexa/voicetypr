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

test('the run ID is passed through the environment and must be numeric', () => {
  assert.match(workflow, /ARTIFACT_RUN_ID: \$\{\{ inputs\.artifact_run_id \}\}\n/);
  assert.equal(workflow.match(/inputs\.artifact_run_id/g).length, 1);
  assert.match(workflow, /\$env:ARTIFACT_RUN_ID -notmatch '\\A\[0-9\]\{1,20\}\\z'\) \{ throw/);
});

test('dump analysis is bounded and cannot wait for input', () => {
  const body = script.match(/^function Write-DumpAnalysis[\s\S]*?^}$/m)[0];
  assert.doesNotMatch(body, /& \$Cdb/);
  assert.match(body, /-RedirectStandardInput \$empty -RedirectStandardOutput \$output -RedirectStandardError \$errors/);
  assert.match(body, /WaitForExit\(180000\)[\s\S]*Stop-Tree \$debugger/);
});

test('audio services are restored in dependency order', () => {
  const body = script.match(/^function Restore-Audio[\s\S]*?^}$/m)[0];
  assert.match(body, /foreach \(\$name in @\('AudioEndpointBuilder', 'Audiosrv'\)\)/);
  assert.doesNotMatch(body, /Reverse/);
});

test('the installed PDB is searched before the symbol server', () => {
  assert.match(script, /^\$symbolPath = "\$installDir;srv\*\$work\\sym\*https:\/\/msdl\.microsoft\.com\/download\/symbols"$/m);
});

test('cleanup deletes dumps before anything that could fail', () => {
  const cleanup = script.slice(script.lastIndexOf('\nfinally {'));
  const deleted = cleanup.indexOf('Remove-Item -LiteralPath $dumpDir ');
  for (const later of ['$ifeoKey', 'Restore-Audio', 'Get-WebViewVersion', 'Invoke-Checked']) {
    assert.ok(deleted < cleanup.indexOf(later), later);
  }
});
