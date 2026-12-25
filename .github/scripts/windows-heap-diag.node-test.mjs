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

test('the runner is a fixed manual choice that routes and names every arm', () => {
  const input = workflow.match(/^      runner:\n((?: {8}.*\n)+)/m)[1];
  assert.match(input, /^ {8}type: choice$/m);
  assert.match(input, /^ {8}required: false$/m);
  assert.match(input, /^ {8}default: 'windows-2022'$/m);
  assert.match(input, /^ {8}options: \['windows-2022', 'depot-windows-2022-16'\]$/m);
  assert.match(workflow, /^ {4}runs-on: \$\{\{ inputs\.runner \}\}$/m);
  assert.match(workflow, /^ {4}name: \$\{\{ matrix\.arm \}\} \(\$\{\{ inputs\.runner \}\}\)$/m);
});

test('page heap fails without cdb instead of launching without it', () => {
  const missing = script.search(/if \(\$Arm -eq 'pageheap' -and -not \$cdb\) \{\s*throw '[^']*cdb\.exe/);
  assert.ok(missing > script.indexOf('$cdb = Install-Cdb'));
  for (const later of ['New-Item -Path $werKey', 'switch ($Arm)', 'while ($script:launches']) {
    assert.ok(missing < script.indexOf(later), later);
  }
  assert.match(script, /if \(\$Arm -eq 'pageheap'\) \{ Invoke-DebuggedLaunch \$cdb \} else \{ Invoke-PlainLaunch \}/);
});

test('page heap waits longer per launch than the other arms', () => {
  assert.match(script, /^\$LaunchSeconds = if \(\$Arm -eq 'pageheap'\) \{ 25 \} else \{ 12 \}$/m);
  for (const name of ['Invoke-PlainLaunch', 'Invoke-DebuggedLaunch']) {
    const body = script.match(new RegExp(`^function ${name}[\\s\\S]*?^}$`, 'm'))[0];
    assert.match(body, /WaitForExit\(\$LaunchSeconds \* 1000\)/, name);
  }
  assert.match(workflow, /^ {4}timeout-minutes: 45$/m);
});

test('audio_stopped warns when audio was already stopped', () => {
  const body = script.match(/^function Stop-Audio[\s\S]*?^}$/m)[0];
  assert.match(body, /\$_\.Status -eq 'Stopped'/);
  assert.match(body, /if \(\$stopped\.Count -gt 0\) \{\s*Write-Host "::warning::\$\(\$stopped -join ', '\) already stopped before being disabled[^\n]*\n\s*\}/);
  assert.ok(body.indexOf('already stopped') < body.indexOf('Stop-Service'));
});

test('a missing audio service is warned about, not fatal', () => {
  const body = script.match(/^function Stop-Audio[\s\S]*?^}$/m)[0];
  assert.match(body, /Get-Service -Name \$audioNames -ErrorAction SilentlyContinue/);
  assert.match(body, /if \(\$missing\.Count -gt 0\) \{\s*Write-Host "::warning::/);
  assert.match(body, /foreach \(\$service in \$script:audioBefore\) \{\s*Set-Service -Name \$service\.Name/);
  assert.doesNotMatch(body, /(Set|Stop)-Service -Name \$name/);
});

test('the runner input only reaches the job name and runs-on', () => {
  const uses = workflow.split('\n').filter((line) => line.includes('inputs.runner'));
  assert.equal(uses.length, 2);
  assert.match(uses[0], /^ {4}name: /);
  assert.match(uses[1], /^ {4}runs-on: /);
});

test('the WebView2 download retries, but a bad signature fails closed without a retry', () => {
  const retry = script.match(/^function Invoke-DownloadWithRetry \{[\s\S]*?^}$/m)[0];
  assert.match(retry, /\[int\]\$MaxAttempts = 4\)/);
  assert.match(
    retry,
    /Remove-Item -LiteralPath \$Path [^\n]*\n\s*try \{\s*Invoke-WebRequest [^\n]*\n\s*return\s*\} catch \{\s*Remove-Item -LiteralPath \$Path /,
  );
  assert.match(retry, /if \(\$attempt -eq \$MaxAttempts\) \{ throw \}\s*Start-Sleep -Seconds \(5 \* \$attempt\)/);
  assert.doesNotMatch(retry, /Get-AuthenticodeSignature/);

  const install = script.match(/^function Install-LatestWebView \{[\s\S]*?^}$/m)[0];
  assert.doesNotMatch(install, /Invoke-WebRequest|\b(for|while)\b\s*\(|\bcatch\b/);
  assert.match(install, /O=Microsoft Corporation/);
  assert.match(
    install,
    /Invoke-DownloadWithRetry [^\n]*-Path \$setup [^\n]*\n\s*\$signature = Get-AuthenticodeSignature -LiteralPath \$setup\s*if \([^\n]*\{\s*Remove-Item -LiteralPath \$setup [^\n]*\n\s*throw /,
  );
  assert.ok(install.indexOf('throw ') < install.indexOf('Invoke-Checked $setup'));
});
