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

if ($env:OS -ne 'Windows_NT') { throw 'The hotkey smoke must run on Windows.' }
if (-not (Test-Path -LiteralPath $ExePath)) { throw 'Executable not found.' }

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

    // Left Ctrl + left Shift + Space, pressed and released.
    public static bool SendShortcut() {
        return Send(new[] {
            Key(0xA2, 0x1D, false), Key(0xA0, 0x2A, false), Key(0x20, 0x39, false),
            Key(0x20, 0x39, true), Key(0xA0, 0x2A, true), Key(0xA2, 0x1D, true),
        });
    }
}
'@

$identifier = 'com.ideaplexa.voicetypr'
$dataDir = Join-Path $env:APPDATA $identifier
$logDir = Join-Path (Join-Path $env:LOCALAPPDATA $identifier) 'logs'
New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
# Setup finished, so no First try step can take the press; a known toggle shortcut.
@{ onboarding_completed = $true; hotkey = 'CommandOrControl+Shift+Space'; recording_mode = 'toggle' } |
    ConvertTo-Json | Set-Content -LiteralPath (Join-Path $dataDir 'settings') -Encoding utf8NoBOM

function Test-LogLine([string]$Pattern) {
    if (-not (Test-Path -LiteralPath $logDir)) { return $false }
    foreach ($file in Get-ChildItem -LiteralPath $logDir -Filter 'voicetypr-*.log') {
        # The app holds the log open for writing; share it rather than lock it.
        $share = [System.IO.FileShare]::ReadWrite -bor [System.IO.FileShare]::Delete
        $stream = [System.IO.File]::Open($file.FullName, 'Open', 'Read', $share)
        try { $text = (New-Object System.IO.StreamReader($stream)).ReadToEnd() } finally { $stream.Dispose() }
        if ($text -match $Pattern) { return $true }
    }
    return $false
}

function Wait-Until([scriptblock]$Condition, [int]$Seconds) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $deadline) {
        if (& $Condition) { return $true }
        Start-Sleep -Milliseconds 250
    }
    return $false
}

$hookLine = 'Toggle: (Starting recording via hotkey|Throttling hotkey press)'
$proc = Start-Process -FilePath $ExePath -PassThru
$appPid = $proc.Id
try {
    if (-not (Wait-Until { Test-LogLine 'keytrigger: native trigger engine started' } 90)) {
        throw 'FAIL: trigger engine did not start'
    }
    $proc.Refresh()
    if (-not (Wait-Until { $proc.Refresh(); $proc.MainWindowHandle -ne [IntPtr]::Zero } 60)) {
        throw 'FAIL: main window did not open'
    }
    $hwnd = $proc.MainWindowHandle
    # Let the bindings rebuild after the engine start.
    Start-Sleep -Seconds 2

    $focused = $false
    for ($i = 0; $i -lt 10 -and -not $focused; $i++) {
        [HotkeySmoke]::Focus($hwnd)
        Start-Sleep -Milliseconds 300
        $focused = [HotkeySmoke]::ForegroundIs([uint32]$appPid)
    }
    if (-not $focused) { throw 'FAIL: focus not acquired' }
    Write-Host 'focus acquired'

    if (Test-LogLine $hookLine) { throw 'FAIL: hook line present before the press' }
    if (-not [HotkeySmoke]::ForegroundIs([uint32]$appPid)) { throw 'FAIL: focus not acquired' }
    if (-not [HotkeySmoke]::SendShortcut()) { throw 'FAIL: SendInput rejected the shortcut' }

    if (-not (Wait-Until { Test-LogLine $hookLine } 20)) {
        if (Test-LogLine 'Toggle: in-app hotkey') {
            throw 'FAIL: only the in-window fallback heard the shortcut; the hook did not'
        }
        throw 'FAIL: the shortcut was not heard'
    }
    Write-Host 'PASS: the keyboard hook heard the shortcut with the Voicetypr window focused'
}
finally {
    Stop-Process -Id $appPid -Force -ErrorAction SilentlyContinue
}
