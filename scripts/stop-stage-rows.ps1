# Stop-stage rows (MOI-1661) on a Windows desktop session, with no person's
# machine involved. Runs the hidden stop-probe CLI of the build's installed
# voicetypr.exe on two pinned public FLEURS clips (5 s and 30 s, CC-BY-4.0):
# each take holds F24 under a real keyboard hook, releases it at the clip's
# speech end plus a gap, and pastes its text into a throwaway WinForms field.
#
# A row fails when its text lands anywhere but its own field, when nothing
# lands, when the clipboard sentinel is not back after the probe exits, or
# when a take is missing. The step summary gets the stage table (numbers
# only) and each row's checks (character counts and flags, never text).
#
# Usage: powershell -File scripts/stop-stage-rows.ps1 -Exe <voicetypr.exe> -Clips <dir> -Out <dir>
param(
  [Parameter(Mandatory)][string]$Exe,
  [Parameter(Mandatory)][string]$Clips,
  [Parameter(Mandatory)][string]$Out,
  [int]$Takes = 5,
  [int]$GapMs = 300,
  [int]$OnnxThreads = 8
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Native {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
  [StructLayout(LayoutKind.Sequential)] public struct GUITHREADINFO {
    public int cbSize; public int flags; public IntPtr hwndActive; public IntPtr hwndFocus;
    public IntPtr hwndCapture; public IntPtr hwndMenuOwner; public IntPtr hwndMoveSize; public IntPtr hwndCaret; public RECT rcCaret;
  }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
  [DllImport("user32.dll")] public static extern bool GetGUIThreadInfo(uint thread, ref GUITHREADINFO info);
  public static IntPtr FocusedWindow() {
    var info = new GUITHREADINFO(); info.cbSize = Marshal.SizeOf(info);
    return GetGUIThreadInfo(0, ref info) ? info.hwndFocus : IntPtr.Zero;
  }
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
}
'@

New-Item -ItemType Directory -Force -Path $Out | Out-Null
$sentinel = 'MOI1661-clip'
$clip5 = Join-Path $Clips '13128254958003826368.wav'
$clip30 = Join-Path $Clips '2508559905589212221.wav'
foreach ($clip in @($clip5, $clip30)) { if (-not (Test-Path -LiteralPath $clip)) { throw "Missing pinned clip $(Split-Path -Leaf $clip)" } }

# Each row is one probe process; a row's takes run in it in order.
$rows = @(
  @{ name = 'parakeet-5s';  clip = $clip5;  engines = @('parakeet'); takes = $Takes },
  @{ name = 'parakeet-30s'; clip = $clip30; engines = @('parakeet'); takes = $Takes },
  @{ name = 'whisper-5s';   clip = $clip5;  engines = @('whisper');  takes = $Takes },
  @{ name = 'whisper-30s';  clip = $clip30; engines = @('whisper');  takes = $Takes },
  # Parakeet, then Whisper (which unloads Parakeet), then Parakeet's cold reload.
  @{ name = 'reload-5s';    clip = $clip5;  engines = @('parakeet', 'whisper', 'parakeet'); takes = 1 }
)

# --- The throwaway host: field T takes the text, field D must stay empty ---
$hostScript = Join-Path $Out 'host.ps1'
@'
param([string]$Dir)
Add-Type -AssemblyName System.Windows.Forms
$boxes = @{}
$handles = @{}
function Win($name, $x, $y) {
  $f = New-Object Windows.Forms.Form
  $f.Text = "MOI1661-$name"; $f.Width = 420; $f.Height = 110
  $f.StartPosition = 'Manual'; $f.Left = $x; $f.Top = $y
  $t = New-Object Windows.Forms.TextBox
  $t.Width = 360; $t.Top = 20; $t.Left = 20; $t.MaxLength = 0
  $t.Add_GotFocus({ $this.SelectionStart = $this.TextLength })
  $t.Add_MouseUp({ $this.SelectionStart = $this.TextLength })
  $f.Controls.Add($t); $f.Show()
  $boxes[$name] = $t
  $handles[$name] = @{ form = $f.Handle.ToInt64(); edit = $t.Handle.ToInt64() }
}
Win 'T' 20 120
Win 'D' 520 120
$handles | ConvertTo-Json | Set-Content -Path "$Dir\host-ready"
while ($true) {
  [Windows.Forms.Application]::DoEvents()
  Start-Sleep -Milliseconds 15
  if (Test-Path "$Dir\dump") {
    Remove-Item "$Dir\dump"
    # Lengths only: the transcript never leaves the field.
    @{ T = $boxes['T'].TextLength; D = $boxes['D'].TextLength } | ConvertTo-Json | Set-Content "$Dir\state.json"
  }
  if (Test-Path "$Dir\quit") { break }
}
'@ | Set-Content -Path $hostScript

function Wait-File($path, $seconds = 15) {
  $deadline = (Get-Date).AddSeconds($seconds)
  while (-not (Test-Path $path)) {
    if ((Get-Date) -gt $deadline) { throw "Timed out waiting for $(Split-Path -Leaf $path)" }
    Start-Sleep -Milliseconds 50
  }
}
function Field-Lengths {
  Remove-Item (Join-Path $Out 'state.json') -ErrorAction SilentlyContinue
  Set-Content (Join-Path $Out 'dump') 'x'
  Wait-File (Join-Path $Out 'state.json')
  Start-Sleep -Milliseconds 100
  Get-Content (Join-Path $Out 'state.json') -Raw | ConvertFrom-Json
}
function Edit($name) { [IntPtr][int64]$script:handles.$name.edit }
function Click($name) {
  $r = New-Object Native+RECT
  if (-not [Native]::GetWindowRect((Edit $name), [ref]$r)) { throw "No rectangle for $name" }
  [Native]::SetCursorPos($r.Right - 8, [int](($r.Top + $r.Bottom) / 2)) | Out-Null
  Start-Sleep -Milliseconds 50
  [Native]::mouse_event(0x2, 0, 0, 0, [UIntPtr]::Zero)
  [Native]::mouse_event(0x4, 0, 0, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 300
}
function Focused-On($name) { [Native]::FocusedWindow() -eq (Edit $name) }

# The person's clipboard, every format we can carry, kept in files under this
# run's own folder until the restore at the end is verified. Never read into
# the log or copied anywhere else.
function Save-Clipboard($dir) {
  New-Item -ItemType Directory -Force -Path $dir | Out-Null
  $saved = New-Object System.Collections.Generic.List[object]
  $data = [Windows.Forms.Clipboard]::GetDataObject()
  if ($data) {
    $i = 0
    foreach ($format in $data.GetFormats($false)) {
      try { $value = $data.GetData($format, $false) } catch { continue }
      $file = Join-Path $dir "f$i"
      if ($value -is [string]) { [IO.File]::WriteAllText($file, $value, [Text.Encoding]::UTF8); $kind = 'string' }
      elseif ($value -is [string[]]) { [IO.File]::WriteAllLines($file, $value, [Text.Encoding]::UTF8); $kind = 'strings' }
      elseif ($value -is [IO.MemoryStream]) { [IO.File]::WriteAllBytes($file, $value.ToArray()); $kind = 'stream' }
      elseif ($value -is [byte[]]) { [IO.File]::WriteAllBytes($file, $value); $kind = 'bytes' }
      else { continue }
      $saved.Add([pscustomobject]@{ format = $format; kind = $kind; file = "f$i" })
      $i++
    }
  }
  ConvertTo-Json -InputObject @($saved) -Depth 3 | Set-Content (Join-Path $dir 'formats.json')
}
function Restore-Clipboard($dir) {
  $saved = @(Get-Content (Join-Path $dir 'formats.json') -Raw | ConvertFrom-Json)
  if ($saved.Count -eq 0) {
    [Windows.Forms.Clipboard]::Clear()
    $now = [Windows.Forms.Clipboard]::GetDataObject()
    return ($null -eq $now -or @($now.GetFormats($false)).Count -eq 0)
  }
  $object = New-Object Windows.Forms.DataObject
  foreach ($entry in $saved) {
    $file = Join-Path $dir $entry.file
    if ($entry.kind -eq 'string') { $object.SetData($entry.format, $false, [IO.File]::ReadAllText($file, [Text.Encoding]::UTF8)) }
    elseif ($entry.kind -eq 'strings') { $object.SetData($entry.format, $false, [string[]][IO.File]::ReadAllLines($file, [Text.Encoding]::UTF8)) }
    elseif ($entry.kind -eq 'stream') { $object.SetData($entry.format, $false, (New-Object IO.MemoryStream(, [IO.File]::ReadAllBytes($file)))) }
    else { $object.SetData($entry.format, $false, [byte[]][IO.File]::ReadAllBytes($file)) }
  }
  [Windows.Forms.Clipboard]::SetDataObject($object, $true)
  Start-Sleep -Milliseconds 200
  $current = [Windows.Forms.Clipboard]::GetDataObject()
  if ($null -eq $current) { return $false }
  $now = @($current.GetFormats($false))
  foreach ($entry in $saved) { if ($now -notcontains $entry.format) { return $false } }
  return $true
}
function Quote($value) { '"' + $value + '"' }

$clipboardDir = Join-Path $Out 'clipboard'
Save-Clipboard $clipboardDir

# CPU Whisper (hosted runners have no GPU for the Vulkan sidecar); Polish stays
# off with no licence. Refuses to touch settings it did not create.
$data = Join-Path $env:APPDATA 'com.ideaplexa.voicetypr'
New-Item -ItemType Directory -Force -Path $data | Out-Null
$settings = Join-Path $data 'settings'
if (Test-Path -LiteralPath $settings) { throw 'This machine already has Voicetypr settings; refusing to replace them.' }
$createdSettings = $false

# Five rows share the 75-minute step: 12 minutes each leaves room for the
# summary below.
$rowLimitMs = 12 * 60 * 1000
$results = New-Object System.Collections.Generic.List[object]
$failed = $false
$clipboardRestored = $false
$hostProc = $null
try {
  '{"transcription_acceleration":"cpu"}' | Set-Content -LiteralPath $settings -Encoding ascii
  $createdSettings = $true
  $hostProc = Start-Process powershell -ArgumentList @('-NoProfile', '-STA', '-File', (Quote $hostScript), '-Dir', (Quote $Out)) -PassThru
  Wait-File (Join-Path $Out 'host-ready') 30
  Start-Sleep -Milliseconds 200
  $script:handles = Get-Content (Join-Path $Out 'host-ready') -Raw | ConvertFrom-Json
  Start-Sleep -Milliseconds 800

  foreach ($row in $rows) {
    $lines = Join-Path $Out "$($row.name).jsonl"
    # The probe's stderr stays in this file on the runner; it is never printed.
    $errors = Join-Path $Out "$($row.name).err"
    Remove-Item $lines, $errors -ErrorAction SilentlyContinue
    Click 'T'
    if (-not (Focused-On 'T')) { throw "Could not put focus in the target field for $($row.name)" }
    Set-Clipboard -Value $sentinel
    $before = Field-Lengths
    $probeArgs = @('stop-probe', '--wav', (Quote $row.clip), '--takes', "$($row.takes)", '--gap-ms', "$GapMs",
      '--onnx-threads', "$OnnxThreads", '--cli-decode', '--download', '--out', (Quote $lines))
    foreach ($engine in $row.engines) { $probeArgs += @('--engine', $engine) }
    $p = Start-Process -FilePath $Exe -ArgumentList $probeArgs -PassThru -RedirectStandardError $errors
    # Holding the handle keeps ExitCode readable after the process exits.
    $null = $p.Handle
    # Focus must stay in T for the whole row. One click is allowed in the
    # first five seconds, while the probe sets up its hidden window.
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $refocused = $false
    $focusLeft = $false
    $timedOut = $false
    while (-not $p.HasExited) {
      if ($watch.ElapsedMilliseconds -gt $rowLimitMs) { $p.Kill(); $timedOut = $true; break }
      Start-Sleep -Milliseconds 500
      if ($p.HasExited -or (Focused-On 'T')) { continue }
      if (-not $refocused -and $watch.ElapsedMilliseconds -lt 5000) {
        Click 'T'; $refocused = $true
        Write-Host "$($row.name): focus left the field while the probe started; clicked it back once"
      } else {
        $focusLeft = $true
      }
    }
    $p.WaitForExit()
    $after = Field-Lengths
    $clip = Get-Clipboard -Raw
    if ($clip) { $clip = $clip.TrimEnd("`r`n") }
    $got = @(Get-Content $lines -ErrorAction SilentlyContinue | ForEach-Object { $_ | ConvertFrom-Json })
    $takeLines = @($got | Where-Object { $_.kind -eq 'take' })
    $cliLines = @($got | Where-Object { $_.kind -eq 'cli' })
    $expected = $row.takes * $row.engines.Count
    $distinct = @($row.engines | Sort-Object -Unique)
    $pasted = @($takeLines | Where-Object { $_.pasted -eq 1 }).Count
    $decoded = @($takeLines | Where-Object { $null -ne $_.decode_ms }).Count
    $heard = @($takeLines | Where-Object { $null -ne $_.hotkey_to_handler_ms }).Count
    $cliDecoded = @($distinct | Where-Object { $e = $_; @($cliLines | Where-Object { $_.engine -eq $e -and $null -ne $_.decode_ms }).Count -eq 1 }).Count
    $added = $after.T - $before.T
    $decoyClean = $after.D -eq $before.D
    $clipBack = $clip -eq $sentinel
    $why = @()
    if ($timedOut) { $why += 'timed out' }
    elseif ($p.ExitCode -ne 0) { $why += "exit $($p.ExitCode)" }
    if ($takeLines.Count -ne $expected) { $why += "$($takeLines.Count) of $expected takes" }
    if ($pasted -ne $expected) { $why += "$pasted of $expected takes pasted" }
    if ($decoded -ne $expected) { $why += "$decoded of $expected takes decoded" }
    if ($heard -ne $expected) { $why += "$heard of $expected releases heard by the hook" }
    if ($cliDecoded -ne $distinct.Count) { $why += "$cliDecoded of $($distinct.Count) CLI decodes" }
    if ($added -le 0) { $why += 'nothing landed in the field' }
    if (-not $decoyClean) { $why += 'text landed in the decoy field' }
    if ($focusLeft) { $why += 'focus left the field' }
    if (-not $clipBack) { $why += 'the clipboard sentinel was not restored' }
    $verdict = if ($why.Count -eq 0) { 'PASS' } else { 'FAIL' }
    if ($verdict -eq 'FAIL') { $script:failed = $true }
    $results.Add([pscustomobject]@{ row = $row.name; verdict = $verdict; why = ($why -join '; '); takes = $takeLines.Count; pasted = $pasted; field_chars_added = $added; decoy_clean = $decoyClean; focus_stayed = (-not $focusLeft); refocused = $refocused; clipboard_back = $clipBack; lines = $lines })
    Write-Host "$($row.name) $verdict $($why -join '; ') (takes $($takeLines.Count), chars added $added, decoy clean $decoyClean, focus stayed $(-not $focusLeft), clipboard back $clipBack)"
  }
} finally {
  Set-Content (Join-Path $Out 'quit') 'x'
  if ($hostProc -and -not $hostProc.WaitForExit(5000)) { $hostProc.Kill() }
  Remove-Item $hostScript -ErrorAction SilentlyContinue
  if ($createdSettings) { Remove-Item -LiteralPath $settings -ErrorAction SilentlyContinue }
  try { $clipboardRestored = Restore-Clipboard $clipboardDir } catch { $clipboardRestored = $false }
  if ($clipboardRestored) { Remove-Item -LiteralPath $clipboardDir -Recurse -Force }
  else { Write-Host 'The clipboard restore could not be verified; the saved copy stays in the run folder.' }
  if ($env:GITHUB_STEP_SUMMARY) {
    $md = @('## Stop-stage rows (windows-2022, 4 vCPU VM)', '',
      'Parakeet V3 on ONNX Runtime at 8 intra-op threads, Whisper Base (English) on the CPU. Whisper on Vulkan is not measurable here: hosted runners have no GPU.',
      'Decode / CLI decode compares each take with the same clip''s decode through the CLI file path in the same process on this runner.',
      'Pill settle is the app''s fixed 20 ms sleep after hiding the pill; the probe has no pill, so it is synthetic. Release to SendInput includes it, as a take with a pill does.', '')
    $pairs = @($results | Where-Object { Test-Path $_.lines } | ForEach-Object { "$($_.row)=$($_.lines)" })
    if ($pairs.Count -gt 0) { $md += (& node (Join-Path $PSScriptRoot 'stop-stage-table.cjs') @pairs) }
    $md += ''; $md += '| Row | Verdict | Why | Takes | Pasted | Field chars added | Decoy clean | Focus stayed | Refocus click | Clipboard back |'; $md += '| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |'
    foreach ($r in $results) { $md += "| $($r.row) | $($r.verdict) | $($r.why) | $($r.takes) | $($r.pasted) | $($r.field_chars_added) | $($r.decoy_clean) | $($r.focus_stayed) | $($r.refocused) | $($r.clipboard_back) |" }
    $md += ''; $md += "Clipboard restored at the end: $clipboardRestored"
    $md -join "`n" | Add-Content $env:GITHUB_STEP_SUMMARY
  }
}
if ($failed -or -not $clipboardRestored -or $results.Count -ne $rows.Count) { Write-Error 'A stop-stage row failed'; exit 1 }
