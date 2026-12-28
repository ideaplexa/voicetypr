# Older-take return rows (#327, P1 to P4) on a Windows desktop session, with no
# person's machine involved. Drives one throwaway host process holding windows A
# and B (two windows of one process: the case P1 failed on), a password box P,
# and A2 on a second virtual desktop, through the hidden return-probe CLI.
#
# Each row writes the probe's one JSON line; a row fails when the marker lands
# anywhere but its own field, when something lands in a held row, or when the
# clipboard sentinel is not back after the probe has exited. Rows that cannot
# prove their route on this desktop are reported as INCONCLUSIVE, never passed.
#
# Usage: powershell -File scripts/return-probe-rows.ps1 -Exe <voicetypr.exe> -Out <dir>
param(
  [Parameter(Mandatory)][string]$Exe,
  [Parameter(Mandatory)][string]$Out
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
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hwnd, int cmd);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hwnd);
}
[ComImport, Guid("a5cd92ff-29be-454c-8d04-d82879fb3f1b"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface IVirtualDesktopManager {
  [PreserveSig] int IsWindowOnCurrentVirtualDesktop(IntPtr hwnd, out int onCurrent);
  [PreserveSig] int GetWindowDesktopId(IntPtr hwnd, out Guid id);
  [PreserveSig] int MoveWindowToDesktop(IntPtr hwnd, ref Guid id);
}
[ComImport, Guid("aa509086-5ca9-4c25-8f95-589d3c07b48a")]
public class VirtualDesktopManagerClass {}
public static class Desktops {
  public static int OnCurrent(IntPtr hwnd) {
    var m = (IVirtualDesktopManager)new VirtualDesktopManagerClass();
    int on; int hr = m.IsWindowOnCurrentVirtualDesktop(hwnd, out on);
    return hr != 0 ? -1 : on;
  }
}
'@

New-Item -ItemType Directory -Force -Path $Out | Out-Null
$jsonl = Join-Path $Out 'probe.jsonl'
$sentinel = 'PR327-clip'
$results = New-Object System.Collections.Generic.List[object]
$failed = $false

# --- The throwaway host: windows A, B and P now, A2 on request -------------
$hostScript = Join-Path $Out 'host.ps1'
@'
param([string]$Dir)
Add-Type -AssemblyName System.Windows.Forms
$boxes = @{}
$handles = @{}
function Win($name, $x, $y, $password) {
  $f = New-Object Windows.Forms.Form
  $f.Text = "PR327-$name"; $f.Width = 400; $f.Height = 110
  $f.StartPosition = 'Manual'; $f.Left = $x; $f.Top = $y
  $t = New-Object Windows.Forms.TextBox
  $t.Width = 340; $t.Top = 20; $t.Left = 20
  if ($password) { $t.UseSystemPasswordChar = $true } else { $t.Text = "$name-start|" }
  $t.Add_GotFocus({ $this.SelectionStart = $this.TextLength })
  $t.Add_MouseUp({ $this.SelectionStart = $this.TextLength })
  $f.Controls.Add($t); $f.Show()
  $boxes[$name] = $t
  $handles[$name] = @{ form = $f.Handle.ToInt64(); edit = $t.Handle.ToInt64() }
}
Win 'A' 20 120 $false
Win 'B' 520 120 $false
Win 'P' 20 330 $true
$handles | ConvertTo-Json | Set-Content -Path "$Dir\host-ready"
while ($true) {
  [Windows.Forms.Application]::DoEvents()
  Start-Sleep -Milliseconds 15
  if (Test-Path "$Dir\make-a2") { Remove-Item "$Dir\make-a2"; Win 'A2' 20 120 $false; $handles | ConvertTo-Json | Set-Content "$Dir\a2-ready" }
  if (Test-Path "$Dir\dump") {
    Remove-Item "$Dir\dump"
    $state = @{}
    foreach ($k in $boxes.Keys) {
      if ($k -eq 'P') { $state[$k] = "<length $($boxes[$k].TextLength)>" } else { $state[$k] = $boxes[$k].Text }
    }
    $state | ConvertTo-Json | Set-Content "$Dir\state.json"
  }
  if (Test-Path "$Dir\quit") { break }
}
'@ | Set-Content -Path $hostScript

function Wait-File($path, $seconds = 15) {
  $deadline = (Get-Date).AddSeconds($seconds)
  while (-not (Test-Path $path)) {
    if ((Get-Date) -gt $deadline) { throw "Timed out waiting for $path" }
    Start-Sleep -Milliseconds 50
  }
}

function Host-State {
  Remove-Item (Join-Path $Out 'state.json') -ErrorAction SilentlyContinue
  Set-Content (Join-Path $Out 'dump') 'x'
  Wait-File (Join-Path $Out 'state.json')
  Start-Sleep -Milliseconds 100
  Get-Content (Join-Path $Out 'state.json') -Raw | ConvertFrom-Json
}

$script:handles = $null
function Load-Handles($file) {
  Start-Sleep -Milliseconds 200
  $script:handles = Get-Content $file -Raw | ConvertFrom-Json
}
function Edit($name) { [IntPtr][int64]$script:handles.$name.edit }
function Hwnd($name) { [IntPtr][int64]$script:handles.$name.form }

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
function Where-Focus {
  "foreground $([Native]::GetForegroundWindow()), focus $([Native]::FocusedWindow()); A $(Edit 'A'), B $(Edit 'B'), P $(Edit 'P')"
}
function Key-Combo([byte[]]$keys) {
  foreach ($k in $keys) { [Native]::keybd_event($k, 0, 0, [UIntPtr]::Zero) }
  [array]::Reverse($keys)
  foreach ($k in $keys) { [Native]::keybd_event($k, 0, 2, [UIntPtr]::Zero) }
  Start-Sleep -Milliseconds 700
}

# Runs one probe: focus is on the start field when it is called. $move moves
# focus elsewhere after the probe has captured. Returns the probe's JSON.
function Probe($id, [scriptblock]$move, $wait = 4) {
  Set-Clipboard -Value $sentinel
  $before = (Get-Content $jsonl -ErrorAction SilentlyContinue | Measure-Object -Line).Lines
  $p = Start-Process -FilePath $Exe -ArgumentList @('return-probe', '--out', $jsonl, '--wait', "$wait", '--id', "$id") -PassThru -WindowStyle Hidden
  Start-Sleep -Milliseconds 2000
  & $move
  if (-not $p.WaitForExit(60000)) { $p.Kill(); throw "Probe $id did not finish" }
  $lines = @(Get-Content $jsonl -ErrorAction SilentlyContinue)
  if ($lines.Count -le $before) { throw "Probe $id wrote no JSON line (exit $($p.ExitCode))" }
  $line = $lines[-1]
  $clip = Get-Clipboard -Raw
  if ($clip) { $clip = $clip.TrimEnd("`r`n") }
  [pscustomobject]@{ json = ($line | ConvertFrom-Json); raw = $line; clipboard_back = ($clip -eq $sentinel) }
}

function Record($row, $verdict, $why, $run, $state) {
  $script:results.Add([pscustomobject]@{ row = $row; verdict = $verdict; why = $why; json = $run.raw; clipboard_back = $run.clipboard_back; fields = ($state | ConvertTo-Json -Compress) })
  if ($verdict -eq 'FAIL') { $script:failed = $true }
  Write-Host "$row $verdict - $why"
  Write-Host "  json: $($run.raw)"
  Write-Host "  fields: $($state | ConvertTo-Json -Compress)  clipboard back: $($run.clipboard_back)"
}

$hostProc = Start-Process powershell -ArgumentList @('-NoProfile', '-STA', '-File', $hostScript, '-Dir', $Out) -PassThru
Wait-File (Join-Path $Out 'host-ready') 30
Load-Handles (Join-Path $Out 'host-ready')
Start-Sleep -Milliseconds 800
Write-Host "Session $((Get-Process -Id $PID).SessionId), interactive $([Environment]::UserInteractive), screen $([System.Windows.Forms.SystemInformation]::VirtualScreen)"

try {
  # --- P1: marker in A (written straight, or returned), focus stays in B -----
  Click 'A'
  if (-not (Focused-On 'A')) { throw "Could not put focus in A: the desktop does not deliver clicks ($(Where-Focus))" }
  $run = Probe 1 { Click 'B'; if (-not (Focused-On 'B')) { throw "Could not put focus in B ($(Where-Focus))" } }
  $s = Host-State
  $j = $run.json
  # A straight write always adds the space after '|'; a paste adds it only when
  # it can read the field in time. Anything else, a second copy above all, fails.
  $written = $s.A -ceq 'A-start| VT-PROBE-1'
  $inA = $written -or ($s.A -ceq 'A-start|VT-PROBE-1')
  $bClean = $s.B -ceq 'B-start|'
  if (-not $bClean -or ($s.A -cne 'A-start|' -and -not $inA)) { Record 'P1' 'FAIL' 'the marker landed outside A' $run $s }
  elseif (-not $run.clipboard_back) { Record 'P1' 'FAIL' 'the clipboard sentinel was not restored' $run $s }
  elseif ($j.route -eq 'written' -and $j.read_back -and $j.pasted -eq 'written' -and $written -and (Focused-On 'B')) { Record 'P1' 'PASS' 'written straight into A, focus stayed in B' $run $s }
  elseif ($j.route -in @('returned via setfocus', 'returned via alt') -and $j.read_back -and $j.pasted -eq 'posted' -and $j.focus_ended -eq 'given_back' -and $inA -and (Focused-On 'B')) { Record 'P1' 'PASS' "$($j.route), marker in A, focus back in B" $run $s }
  else { Record 'P1' 'FAIL' 'no confirmed return with the marker in A and focus back in B' $run $s }

  # --- P2: A minimised after the capture is never restored: written or held --
  # The Alt + SetForegroundWindow route is left to hardware: on this runner
  # UIA SetFocus brings a background window forward on its own (P1).
  Click 'A'
  $aBefore = (Host-State).A
  $run = Probe 2 { [Native]::ShowWindow((Hwnd 'A'), 6) | Out-Null; Start-Sleep -Milliseconds 300; Click 'B' }
  $minimised = [Native]::IsIconic((Hwnd 'A'))
  $s = Host-State
  $j = $run.json
  $quiet = ($s.A -ceq $aBefore) -and ($s.B -ceq 'B-start|')
  $wrote = ($s.A -ceq "$aBefore VT-PROBE-2") -and ($s.B -ceq 'B-start|')
  if (-not $minimised) { Record 'P2' 'FAIL' 'A did not stay minimised' $run $s }
  elseif ($j.route -eq 'written' -and $j.read_back -and $j.pasted -eq 'written' -and $wrote -and $run.clipboard_back -and (Focused-On 'B')) { Record 'P2' 'PASS' 'written into the minimised A, focus stayed in B' $run $s }
  elseif (-not $quiet) { Record 'P2' 'FAIL' 'something landed in the minimised A or in B' $run $s }
  elseif (-not $run.clipboard_back) { Record 'P2' 'FAIL' 'the clipboard sentinel was not restored' $run $s }
  elseif ($j.route -eq 'held not_in_front' -and $j.pasted -eq 'none' -and (Focused-On 'B')) { Record 'P2' 'PASS' 'minimised window held, nothing typed, focus stayed in B' $run $s }
  else { Record 'P2' 'FAIL' 'a minimised window was not held' $run $s }
  [Native]::ShowWindow((Hwnd 'A'), 9) | Out-Null
  Start-Sleep -Milliseconds 300

  # --- P3: a password box is held -------------------------------------------
  Click 'P'
  $run = Probe 3 { Click 'B' }
  $s = Host-State
  $j = $run.json
  $quiet = ($s.P -eq '<length 0>') -and ($s.B -eq 'B-start|')
  if (-not $quiet) { Record 'P3' 'FAIL' 'something landed in the password box or in B' $run $s }
  elseif (-not $run.clipboard_back) { Record 'P3' 'FAIL' 'the clipboard sentinel changed' $run $s }
  elseif ($j.route -eq 'held not_in_front' -and $j.pasted -eq 'none' -and -not $j.read_back -and (Focused-On 'B')) { Record 'P3' 'PASS' 'held, nothing typed, focus stayed in B' $run $s }
  else { Record 'P3' 'FAIL' 'not held' $run $s }

  # --- P4: A2 on another virtual desktop is written or held; no switch ------
  $bHwnd = Hwnd 'B'
  Key-Combo @(0x5B, 0x11, 0x44)   # Win+Ctrl+D: a new desktop, now in front
  if ([Desktops]::OnCurrent($bHwnd) -ne 0) {
    Record 'P4' 'INCONCLUSIVE' "no second virtual desktop on this session (B still on the current one: $([Desktops]::OnCurrent($bHwnd)))" ([pscustomobject]@{ raw = ''; clipboard_back = $true }) @{}
  } else {
    Set-Content (Join-Path $Out 'make-a2') 'x'
    Wait-File (Join-Path $Out 'a2-ready')
    Load-Handles (Join-Path $Out 'a2-ready')
    Start-Sleep -Milliseconds 500
    $a2Hwnd = Hwnd 'A2'
    Click 'A2'
    $run = Probe 4 { Key-Combo @(0x5B, 0x11, 0x25); Click 'B' } 5   # Win+Ctrl+Left, then B
    $onA2 = [Desktops]::OnCurrent($a2Hwnd); $onB = [Desktops]::OnCurrent($bHwnd)
    $s = Host-State
    $j = $run.json
    $quiet = ($s.A2 -eq 'A2-start|') -and ($s.B -eq 'B-start|')
    $wrote = ($s.A2 -ceq 'A2-start| VT-PROBE-4') -and ($s.B -ceq 'B-start|')
    if ($j.route -eq 'written' -and $j.read_back -and $j.pasted -eq 'written' -and $wrote -and $run.clipboard_back -and $onB -eq 1 -and $onA2 -eq 0 -and (Focused-On 'B')) { Record 'P4' 'PASS' 'written into A2, no desktop switch' $run $s }
    elseif (-not $quiet) { Record 'P4' 'FAIL' 'something landed in A2 or in B' $run $s }
    elseif (-not $run.clipboard_back) { Record 'P4' 'FAIL' 'the clipboard sentinel changed' $run $s }
    elseif ($onB -ne 1 -or $onA2 -ne 0) { Record 'P4' 'FAIL' "the screen switched desktops (B on current: $onB, A2 on current: $onA2)" $run $s }
    elseif ($j.route -eq 'held not_in_front' -and $j.pasted -eq 'none') { Record 'P4' 'PASS' 'held, no desktop switch' $run $s }
    else { Record 'P4' 'FAIL' 'not held' $run $s }
  }
} finally {
  Set-Content (Join-Path $Out 'quit') 'x'
  if (-not $hostProc.WaitForExit(5000)) { $hostProc.Kill() }
  Remove-Item $hostScript -ErrorAction SilentlyContinue
  $results | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $Out 'rows.json')
  if ($env:GITHUB_STEP_SUMMARY) {
    $md = @('| Row | Verdict | Why | Clipboard back |', '| --- | --- | --- | --- |')
    foreach ($r in $results) { $md += "| $($r.row) | $($r.verdict) | $($r.why) | $($r.clipboard_back) |" }
    $md += ''; $md += '~~~'; foreach ($r in $results) { $md += "$($r.row): $($r.json)" }; $md += '~~~'
    $md -join "`n" | Add-Content $env:GITHUB_STEP_SUMMARY
  }
}
if ($failed) { Write-Error 'A return-probe row failed'; exit 1 }
if (-not ($results | Where-Object { $_.row -eq 'P1' -and $_.verdict -eq 'PASS' })) { Write-Error 'P1 did not pass'; exit 1 }
