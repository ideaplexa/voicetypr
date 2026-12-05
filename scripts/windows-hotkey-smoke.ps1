# CI smoke: the Windows keyboard hook hears the recording shortcut while a
# Voicetypr window has focus (MOI-1013, tauri-apps/wry#1761).
#
# Seeds a known shortcut into the runner's throwaway profile, launches the built
# exe, brings its main window to the front, sends the shortcut with SendInput and
# waits for a line only the hook path writes. The DOM fallback in the window
# logs different lines, so it cannot make this pass. No microphone is needed: a
# start that fails afterwards is fine. Prints labels only, never paths or log text.
#
# Usage: pwsh scripts/windows-hotkey-smoke.ps1 -ExePath <voicetypr.exe>

param(
    [Parameter(Mandatory = $true)]
    [string]$ExePath
)

$ErrorActionPreference = 'Stop'

$script:appPid = $null
function Stop-App {
    if ($script:appPid) { Stop-Process -Id $script:appPid -Force -ErrorAction SilentlyContinue }
    $script:appPid = $null
    Start-Sleep -Seconds 2
}

# Everything runs inside one boundary: an unexpected error (a file or .NET
# failure whose message may carry a path) prints a fixed label instead.
$failed = $false
try {

if ($env:OS -ne 'Windows_NT') { throw 'FAIL: the hotkey smoke must run on Windows' }
if (-not (Test-Path -LiteralPath $ExePath)) { throw 'FAIL: executable not found' }

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class HotkeySmoke {
    [StructLayout(LayoutKind.Sequential)]
    struct KEYBDINPUT { public ushort wVk; public ushort wScan; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Sequential)]
    struct MOUSEINPUT { public int dx; public int dy; public uint mouseData; public uint dwFlags; public uint time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Explicit)]
    struct INPUTUNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
    [StructLayout(LayoutKind.Sequential)]
    struct INPUT { public uint type; public INPUTUNION u; }

    [DllImport("user32.dll", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] inputs, int size);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr hwnd, int cmd);
    [DllImport("user32.dll")] static extern bool BringWindowToTop(IntPtr hwnd);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);

    const uint INPUT_KEYBOARD = 1;
    const uint KEYEVENTF_KEYUP = 0x0002;

    static INPUT Key(ushort vk, ushort scan, bool up) {
        var input = new INPUT { type = INPUT_KEYBOARD };
        input.u.ki = new KEYBDINPUT { wVk = vk, wScan = scan, dwFlags = up ? KEYEVENTF_KEYUP : 0 };
        return input;
    }

    static bool Send(INPUT[] inputs) {
        return SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(INPUT))) == inputs.Length;
    }

    public static bool ForegroundIs(uint pid) {
        uint owner;
        GetWindowThreadProcessId(GetForegroundWindow(), out owner);
        return owner == pid;
    }

    // A tap of Alt lifts the foreground lock for this process, then the window is raised.
    public static void Focus(IntPtr hwnd) {
        Send(new[] { Key(0x12, 0x38, false), Key(0x12, 0x38, true) });
        ShowWindow(hwnd, 9);
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
    }

    // Left Ctrl + left Shift + Space, pressed and released at typing pace.
    public static bool SendShortcut() {
        var keys = new[] {
            Key(0xA2, 0x1D, false), Key(0xA0, 0x2A, false), Key(0x20, 0x39, false),
            Key(0x20, 0x39, true), Key(0xA0, 0x2A, true), Key(0xA2, 0x1D, true),
        };
        foreach (var key in keys) {
            if (!Send(new[] { key })) return false;
            System.Threading.Thread.Sleep(40);
        }
        return true;
    }

    // A lone left Ctrl tap.
    public static bool SendCtrlTap() {
        if (!Send(new[] { Key(0xA2, 0x1D, false) })) return false;
        System.Threading.Thread.Sleep(60);
        return Send(new[] { Key(0xA2, 0x1D, true) });
    }

    [StructLayout(LayoutKind.Sequential)]
    struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    const uint INPUT_MOUSE = 0;

    // Click inside the window's content so the web view itself has focus.
    public static bool ClickContent(IntPtr hwnd) {
        RECT r;
        if (!GetWindowRect(hwnd, out r)) return false;
        SetCursorPos(r.Left + (r.Right - r.Left) * 3 / 4, r.Bottom - 40);
        var down = new INPUT { type = INPUT_MOUSE };
        down.u.mi = new MOUSEINPUT { dwFlags = 0x0002 };
        var up = new INPUT { type = INPUT_MOUSE };
        up.u.mi = new MOUSEINPUT { dwFlags = 0x0004 };
        return Send(new[] { down, up });
    }
}
'@

$identifier = 'com.ideaplexa.voicetypr'
$dataDir = Join-Path $env:APPDATA $identifier
$logDir = Join-Path (Join-Path $env:LOCALAPPDATA $identifier) 'logs'
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null

# Setup finished, so no First try step can take the press, and a known shortcut.
function Set-Seed([hashtable]$Shortcut) {
    $settings = @{ onboarding_completed = $true; recording_mode = 'toggle' } + $Shortcut
    $settings | ConvertTo-Json -Depth 5 |
        Set-Content -LiteralPath (Join-Path $dataDir 'settings') -Encoding utf8NoBOM
}
$comboSeed = @{ hotkey = 'CommandOrControl+Shift+Space'; shortcut_bindings = @() }
# A lone Ctrl tap toggles, the shape the setup writer saves.
$ctrlTapSeed = @{
    hotkey = ''
    shortcut_bindings = @(@{
        id = 'onboarding-primary-hold'; action = 'toggle_recording'; shortcut = ''; trigger = 'pressed'
        enabled = $true; allow_risky_combo = $false; trigger_kind = 'isolated_tap'
        modifier = @{ modifier = 'control'; side = 'either' }
    })
}

function Get-LogCount([string]$Pattern) {
    if (-not (Test-Path -LiteralPath $logDir)) { return 0 }
    $count = 0
    foreach ($file in Get-ChildItem -LiteralPath $logDir -Filter 'voicetypr-*.log') {
        # The app holds the log open for writing; share it rather than lock it.
        $share = [System.IO.FileShare]::ReadWrite -bor [System.IO.FileShare]::Delete
        $stream = [System.IO.File]::Open($file.FullName, 'Open', 'Read', $share)
        try { $text = (New-Object System.IO.StreamReader($stream)).ReadToEnd() } finally { $stream.Dispose() }
        $count += [regex]::Matches($text, $Pattern).Count
    }
    return $count
}

function Test-LogLine([string]$Pattern) { return (Get-LogCount $Pattern) -gt 0 }

function Wait-Until([scriptblock]$Condition, [int]$Seconds) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $deadline) {
        if (& $Condition) { return $true }
        Start-Sleep -Milliseconds 250
    }
    return $false
}

# Only the hook route writes these; a focused press may stop a start the
# previous press made, so a hook stop counts too.
$hookLine = 'Toggle: (Starting recording via hotkey|Stopping recording via hotkey|stop requested while starting|Cancelled a start that was still validating|Throttling hotkey press)'
$inWindowLine = 'Toggle: in-app hotkey'

# Sends one press and reports which routes logged it, counting only the lines
# this press added. With an owner, that process must own the foreground right
# before the keys go out.
function Send-Press([string]$Name, [scriptblock]$Keys, [uint32]$Owner = 0) {
    if ($Owner -and -not [HotkeySmoke]::ForegroundIs($Owner)) {
        throw "FAIL: focus moved away before $Name"
    }
    $hookBefore = Get-LogCount $hookLine
    $windowBefore = Get-LogCount $inWindowLine
    if (-not (& $Keys)) { throw 'FAIL: SendInput rejected the press' }
    $heard = Wait-Until { (Get-LogCount $hookLine) -gt $hookBefore } 8
    $inWindow = (Get-LogCount $inWindowLine) -gt $windowBefore
    Write-Host ("{0}: hook {1}, in-window route {2}" -f $Name, $heard, $inWindow)
    Start-Sleep -Milliseconds 1200
    return $heard
}
$combo = { [HotkeySmoke]::SendShortcut() }
$ctrlTap = { [HotkeySmoke]::SendCtrlTap() }

function Set-Focus([System.Diagnostics.Process]$Process) {
    for ($i = 0; $i -lt 10 -and -not [HotkeySmoke]::ForegroundIs([uint32]$Process.Id); $i++) {
        [HotkeySmoke]::Focus($Process.MainWindowHandle)
        Start-Sleep -Milliseconds 300
    }
    return [HotkeySmoke]::ForegroundIs([uint32]$Process.Id)
}

# Launches the app on a fresh log count and brings its main window to the front.
function Start-App {
    $engineBefore = Get-LogCount 'keytrigger: native trigger engine started'
    $app = Start-Process -FilePath $ExePath -PassThru
    $script:appPid = $app.Id
    if (-not (Wait-Until { (Get-LogCount 'keytrigger: native trigger engine started') -gt $engineBefore } 90)) {
        throw 'FAIL: trigger engine did not start'
    }
    if (-not (Wait-Until { $app.Refresh(); $app.MainWindowHandle -ne [IntPtr]::Zero } 60)) {
        throw 'FAIL: main window did not open'
    }
    # Let the bindings rebuild after the engine start.
    Start-Sleep -Seconds 2
    if (-not (Set-Focus $app)) { throw 'FAIL: focus not acquired' }
    Write-Host 'focus acquired'
    Start-Sleep -Milliseconds 800
    return $app
}

    # Part 1: a combo shortcut.
    Set-Seed $comboSeed
    $proc = Start-App
    if (Test-LogLine $hookLine) { throw 'FAIL: hook line present before the press' }
    $ours = [uint32]$script:appPid
    $first = Send-Press 'press 1, combo, our window focused' $combo $ours
    $second = Send-Press 'press 2, combo, our window still focused' $combo $ours
    if (-not [HotkeySmoke]::ClickContent($proc.MainWindowHandle)) { throw 'FAIL: the click in our window was rejected' }
    Start-Sleep -Milliseconds 800
    $clicked = Send-Press 'press 3, combo, after a click in our window' $combo $ours
    $otherApp = $false
    $other = Start-Process -FilePath 'notepad.exe' -PassThru
    try {
        if ((Wait-Until { $other.Refresh(); $other.MainWindowHandle -ne [IntPtr]::Zero } 20) -and (Set-Focus $other)) {
            Start-Sleep -Milliseconds 800
            $otherApp = Send-Press 'press 4, combo, another app focused' $combo
        } else {
            Write-Host 'press 4 skipped: another app could not be focused'
        }
    } finally {
        Stop-Process -Id $other.Id -Force -ErrorAction SilentlyContinue
    }
    Stop-App

    # Part 2: a lone Ctrl tap, the shortcut shape Windows users rely on.
    Set-Seed $ctrlTapSeed
    [void](Start-App)
    $tap = Send-Press 'press 5, lone Ctrl tap, our window focused' $ctrlTap ([uint32]$script:appPid)

    Write-Host ("engine fault: {0}" -f (Test-LogLine 'keytrigger: (SetWindowsHookExW failed|hook message pump failed|event source exited|failed to load)'))

    if (-not $first) {
        if ($otherApp -and -not $second -and -not $clicked) {
            throw 'FAIL: the hook is blind only while the Voicetypr window has focus'
        }
        if ($second -or $clicked) {
            throw 'FAIL: the first press with the Voicetypr window focused was lost; later ones were heard'
        }
        throw 'FAIL: the shortcut was not heard'
    }
    if (-not $second) { throw 'FAIL: press 2 with the Voicetypr window focused was not heard' }
    if (-not $clicked) { throw 'FAIL: press 3 after a click in the Voicetypr window was not heard' }
    if (-not $tap) { throw 'FAIL: the hook did not hear a lone Ctrl tap with the Voicetypr window focused' }
    Write-Host 'PASS: the keyboard hook heard every press made with the Voicetypr window focused'
}
catch {
    $message = $_.Exception.Message
    if ($message -match '^FAIL: [A-Za-z0-9 ,;()-]+$') {
        Write-Host $message
    } else {
        Write-Host 'FAIL: the smoke script stopped on an unexpected error'
    }
    $failed = $true
}
finally {
    Stop-App
}
if ($failed) { exit 1 }
