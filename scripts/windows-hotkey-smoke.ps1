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
# Setup finished, so no First try step can take the press; a known toggle shortcut.
@{ onboarding_completed = $true; hotkey = 'CommandOrControl+Shift+Space'; recording_mode = 'toggle' } |
    ConvertTo-Json | Set-Content -LiteralPath (Join-Path $dataDir 'settings') -Encoding utf8NoBOM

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

    if (Wait-Until { Test-LogLine $hookLine } 15) {
        Write-Host 'PASS: the keyboard hook heard the shortcut with the Voicetypr window focused'
        return
    }
    $heardInWindow = Test-LogLine 'Toggle: in-app hotkey'

    # Diagnosis only: give the web content focus and press again, so the result
    # says whether the window hears the shortcut at all.
    [void][HotkeySmoke]::ClickContent($hwnd)
    Start-Sleep -Milliseconds 500
    if ([HotkeySmoke]::ForegroundIs([uint32]$appPid)) {
        Start-Sleep -Milliseconds 400
        [void][HotkeySmoke]::SendShortcut()
        [void](Wait-Until { (Test-LogLine $hookLine) -or (Test-LogLine 'Toggle: in-app hotkey') } 10)
    }
    # Control press: the same shortcut with another app in front tells a hook
    # that is blind only to our window from one that hears no injected input.
    $hookWithOtherApp = $false
    $other = Start-Process -FilePath 'notepad.exe' -PassThru
    try {
        if (Wait-Until { $other.Refresh(); $other.MainWindowHandle -ne [IntPtr]::Zero } 20) {
            for ($i = 0; $i -lt 10 -and -not [HotkeySmoke]::ForegroundIs([uint32]$other.Id); $i++) {
                [HotkeySmoke]::Focus($other.MainWindowHandle)
                Start-Sleep -Milliseconds 300
            }
            if ([HotkeySmoke]::ForegroundIs([uint32]$other.Id)) {
                $hookCount = Get-LogCount $hookLine
                Start-Sleep -Milliseconds 800
                [void][HotkeySmoke]::SendShortcut()
                $hookWithOtherApp = Wait-Until { (Get-LogCount $hookLine) -gt $hookCount } 10
            } else {
                Write-Host 'control: other app focus not acquired'
            }
        }
    } finally {
        Stop-Process -Id $other.Id -Force -ErrorAction SilentlyContinue
    }
    Write-Host ("hook with another app focused: {0}" -f $hookWithOtherApp)

    $markers = [ordered]@{
        'mode loaded' = 'Recording mode set to'
        'engine health' = 'keytrigger: health'
        'engine fault' = 'keytrigger: (SetWindowsHookExW failed|hook message pump failed|event source exited|failed to load)'
        'window hidden at start' = 'Main window hidden'
        'hook after click' = $hookLine
        'in-window route after click' = 'Toggle: in-app hotkey'
        'other toggle line' = 'Toggle: (Ignoring|Cancelled)'
    }
    foreach ($label in $markers.Keys) {
        Write-Host ("{0}: {1}" -f $label, (Test-LogLine $markers[$label]))
    }
    if ($heardInWindow) {
        throw 'FAIL: only the in-window fallback heard the shortcut; the hook did not'
    }
    throw 'FAIL: the shortcut was not heard'
}
finally {
    Stop-Process -Id $appPid -Force -ErrorAction SilentlyContinue
}
