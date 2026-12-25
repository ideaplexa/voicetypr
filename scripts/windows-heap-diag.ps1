# One arm of the Windows 0xC0000374 (heap corruption) diagnostic: install a
# built installer, launch the app repeatedly until it crashes, and print the
# crash stack. Run by .github/workflows/windows-heap-diag.yml on a throwaway
# runner: it changes HKLM, services and the profile's settings file.
#
# Memory dumps and debugger logs hold process data. They stay in a temp folder
# that is deleted at the end; only !analyze, stacks, modules, exit codes and
# Event 1000 module/offset are printed.
#
# Usage: pwsh scripts/windows-heap-diag.ps1 -InstallerDir <dir> -Arm <arm>

param(
    [Parameter(Mandatory = $true)]
    [string]$InstallerDir,

    [Parameter(Mandatory = $true)]
    [ValidateSet('control', 'pageheap', 'webview2_latest', 'audio_stopped')]
    [string]$Arm
)

$ErrorActionPreference = 'Stop'

if ($env:OS -ne 'Windows_NT') { throw 'The heap diagnostic must run on Windows.' }

$MaxLaunches = 20
# Page heap, cdb and symbol loading are much slower, mostly on a small runner.
$LaunchSeconds = if ($Arm -eq 'pageheap') { 25 } else { 12 }

$installer = Get-ChildItem -LiteralPath $InstallerDir -Recurse -File -Filter 'Voicetypr_*_x64-setup.exe' |
    Select-Object -First 1
if (-not $installer) { throw 'No Voicetypr_*_x64-setup.exe in the installer directory.' }

$base = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { $env:TEMP }
$work = Join-Path $base "vt-heap-diag-$Arm"
$installDir = Join-Path $work 'app'
$dumpDir = Join-Path $work 'dumps'
$appExe = Join-Path $installDir 'voicetypr.exe'
# The installed voicetypr.pdb first; downloaded symbols are cached inside $work.
$symbolPath = "$installDir;srv*$work\sym*https://msdl.microsoft.com/download/symbols"

$werKey = 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\voicetypr.exe'
$ifeoKey = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\voicetypr.exe'
$webViewKey = 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
# Audiosrv first: it depends on AudioEndpointBuilder.
$audioNames = @('Audiosrv', 'AudioEndpointBuilder')

$script:launches = 0
$script:crashes = 0
$script:exitCodes = New-Object System.Collections.Generic.List[string]
$script:audioBefore = @()

function Get-WebViewVersion {
    $reg = Get-ItemProperty -Path $webViewKey -ErrorAction SilentlyContinue
    if ($reg -and $reg.pv -match '\A[0-9.]{1,40}\z') { return $reg.pv }
    return 'unknown'
}

function Find-Cdb {
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\Debuggers\x64\cdb.exe'
    if (Test-Path -LiteralPath $kits) { return $kits }
    $onPath = Get-Command 'cdb.exe' -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    return $null
}

# Best effort: without cdb an arm still reports exit codes and Event 1000.
# The pageheap arm is the exception and fails.
function Install-Cdb {
    $found = Find-Cdb
    if ($found) { return $found }
    if (Get-Command 'choco' -ErrorAction SilentlyContinue) {
        foreach ($package in @('windows-sdk-10-version-2004-windbg', 'windbg')) {
            Write-Host "cdb.exe missing; installing $package"
            try {
                choco install $package -y --no-progress --execution-timeout=420 | Out-Null
                Write-Host "choco exit code: $LASTEXITCODE"
            } catch {
                Write-Host "choco failed for $package"
            }
            $found = Find-Cdb
            if ($found) { return $found }
        }
    }
    # The pageheap arm throws right after this, with its own message.
    if ($Arm -ne 'pageheap') {
        Write-Host '::warning::cdb.exe is unavailable; no stacks will be printed for this arm.'
    }
    return $null
}

function Invoke-Checked([string]$FilePath, [string]$Arguments, [int]$TimeoutSeconds, [string]$What) {
    $proc = Start-Process -FilePath $FilePath -ArgumentList $Arguments -PassThru
    [void]$proc.Handle
    if (-not $proc.WaitForExit($TimeoutSeconds * 1000)) {
        try { $proc.Kill($true) } catch { }
        throw "$What did not finish within $TimeoutSeconds seconds."
    }
    return $proc.ExitCode
}

# Setup finished and no pill, so each launch is a plain startup.
function Set-Seed {
    $dataDir = Join-Path $env:APPDATA 'com.ideaplexa.voicetypr'
    New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
    @{ onboarding_completed = $true; pill_indicator_mode = 'never' } | ConvertTo-Json |
        Set-Content -LiteralPath (Join-Path $dataDir 'settings') -Encoding utf8NoBOM
}

function Stop-Tree($Process) {
    if (-not $Process.HasExited) {
        try { $Process.Kill($true) } catch { }
        [void]$Process.WaitForExit(15000)
    }
    Get-Process -Name 'voicetypr' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 1
}

function Format-Code([int]$Code) { return '0x{0:X8}' -f $Code }

# Prints what follows the VT_CRASH line, which the debugger commands echo just
# before !analyze. Anything earlier (app debug output) is never printed.
function Write-CrashSection([string]$Text) {
    $match = [regex]::Match($Text, '(?m)^VT_CRASH\s*$')
    if (-not $match.Success) {
        Write-Host 'debugger produced no crash section'
        return
    }
    Write-Host '::group::debugger: !analyze -v, all thread stacks, modules'
    Write-Host $Text.Substring($match.Index)
    Write-Host '::endgroup::'
}

# Stack frames only, from the first few first-chance access violations.
function Write-FirstChance([string]$Text) {
    $beforeCrash = [regex]::Split($Text, '(?m)^VT_CRASH\s*$')[0]
    $sections = [regex]::Split($beforeCrash, '(?m)^VT_FIRST_CHANCE\s*$')
    if ($sections.Count -lt 2) { return }
    Write-Host "first-chance access violations: $($sections.Count - 1)"
    foreach ($section in ($sections | Select-Object -Skip 1 -First 3)) {
        $section -split "`r?`n" |
            Where-Object { $_ -match '^(Last event:|\s*#?\s*(Child-SP|RetAddr)|([0-9a-f]{2,3} )?[0-9a-f]{8}`[0-9a-f]{8} )' } |
            Select-Object -First 40 |
            ForEach-Object { Write-Host "  $_" }
    }
}

function Write-CrashEvent([datetime]$Since) {
    $filter = @{ LogName = 'Application'; ProviderName = 'Application Error'; Id = 1000; StartTime = $Since.AddSeconds(-2) }
    for ($i = 0; $i -lt 12; $i++) {
        foreach ($entry in (Get-WinEvent -FilterHashtable $filter -ErrorAction SilentlyContinue)) {
            $props = $entry.Properties
            if (-not $props -or $props.Count -lt 9 -or [string]$props[0].Value -ne 'voicetypr.exe') { continue }
            $module = [string]$props[3].Value
            $version = [string]$props[4].Value
            $exception = [string]$props[6].Value
            $offset = [string]$props[7].Value
            if ($module -match '\A[A-Za-z0-9_.-]{1,128}\z' -and $version -match '\A[0-9.]{1,40}\z' -and
                $exception -match '\A(?:0x)?[0-9a-fA-F]{8}\z' -and $offset -match '\A(?:0x)?[0-9a-fA-F]{1,16}\z') {
                Write-Host "Event 1000: module=$module version=$version exception=$exception offset=$offset"
                return
            }
        }
        Start-Sleep -Milliseconds 500
    }
    Write-Host 'Event 1000: none'
}

# One launch without a debugger. WER writes a dump if it crashes.
function Invoke-PlainLaunch {
    $app = Start-Process -FilePath $appExe -PassThru
    [void]$app.Handle
    $exited = $app.WaitForExit($LaunchSeconds * 1000)
    # A crashed process stays alive while WER writes its dump.
    if (-not $exited -and (Get-Process -Name 'WerFault' -ErrorAction SilentlyContinue)) {
        $exited = $app.WaitForExit(120000)
    }
    if ($exited) {
        $code = $app.ExitCode
        Stop-Tree $app
        return @{ Code = (Format-Code $code); Crashed = ($code -ne 0) }
    }
    Stop-Tree $app
    return @{ Code = 'running'; Crashed = $false }
}

function Read-SharedText([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return '' }
    $share = [System.IO.FileShare]::ReadWrite -bor [System.IO.FileShare]::Delete
    $stream = [System.IO.File]::Open($Path, 'Open', 'Read', $share)
    try { return (New-Object System.IO.StreamReader($stream)).ReadToEnd() } finally { $stream.Dispose() }
}

# One launch under cdb, so first- and second-chance exceptions are caught live.
function Invoke-DebuggedLaunch([string]$Cdb) {
    $full = '.echo VT_CRASH; .lastevent; !analyze -v; ~*kb; lm; q'
    $first = '.echo VT_FIRST_CHANCE; .lastevent; kb; gn'
    $script = Join-Path $work 'cdb-commands.txt'
    $log = Join-Path $work 'cdb.log'
    $empty = Join-Path $work 'stdin.txt'
    Set-Content -LiteralPath $script -Encoding ascii -Value @(
        "sxd -c2 `"$full`" *"
        "sxe -c `"$full`" -c2 `"$full`" c0000374"
        "sxe -c `"$full`" -c2 `"$full`" c0000409"
        "sxe -c `"$full`" -c2 `"$full`" bpe"
        "sxe -c `"$first`" -c2 `"$full`" av"
        'sxe -c ".echo VT_EXIT; .lastevent; q" epr'
        'g'
    )
    Set-Content -LiteralPath $empty -Value '' -NoNewline
    Remove-Item -LiteralPath $log -Force -ErrorAction SilentlyContinue

    # -hd keeps the debugger's own debug heap out; page heap comes from IFEO.
    $arguments = "-hd -lines -logo `"$log`" -y `"$symbolPath`" -cf `"$script`" `"$appExe`""
    $debugger = Start-Process -FilePath $Cdb -ArgumentList $arguments -PassThru -NoNewWindow `
        -RedirectStandardInput $empty -RedirectStandardOutput (Join-Path $work 'cdb.out')
    [void]$debugger.Handle
    $exited = $debugger.WaitForExit($LaunchSeconds * 1000)
    # Let an analysis that has started finish (symbol downloads take a while).
    # A crash right at the deadline gets a moment to reach the log first.
    if (-not $exited) {
        $exited = $debugger.WaitForExit(500)
        if (-not $exited -and (Read-SharedText $log) -match '(?m)^VT_(CRASH|EXIT)\s*$') {
            $exited = $debugger.WaitForExit(420000)
        }
    }
    Stop-Tree $debugger
    $text = Read-SharedText $log
    Write-FirstChance $text

    $lastEvent = [regex]::Match($text, '(?m)^VT_(CRASH|EXIT)\s*\r?\nLast event:[^\r\n]*?code ([0-9a-fA-F]+)')
    $code = if ($lastEvent.Success) { '0x{0:X8}' -f [Convert]::ToUInt32($lastEvent.Groups[2].Value, 16) } else { 'unknown' }
    if ($text -match '(?m)^VT_CRASH\s*$') {
        Write-CrashSection $text
        return @{ Code = $code; Crashed = $true }
    }
    if ($text -match '(?m)^VT_EXIT\s*$') { return @{ Code = $code; Crashed = ($code -ne '0x00000000') } }
    if ($exited) { throw "cdb ended without running the app (exit $($debugger.ExitCode))." }
    return @{ Code = 'running'; Crashed = $false }
}

function Write-DumpAnalysis([string]$Cdb) {
    $dumps = @(Get-ChildItem -LiteralPath $dumpDir -File -Filter '*.dmp' -ErrorAction SilentlyContinue)
    Write-Host "dumps written: $($dumps.Count)"
    if (-not $Cdb) { return }
    $empty = Join-Path $work 'stdin.txt'
    Set-Content -LiteralPath $empty -Value '' -NoNewline
    $output = Join-Path $work 'cdb.analysis.out'
    $errors = Join-Path $work 'cdb.analysis.err'
    foreach ($dump in $dumps) {
        # Bounded: a slow symbol server must not run the job out of time.
        $arguments = "-z `"$($dump.FullName)`" -lines -y `"$symbolPath`" -c `".echo VT_CRASH; .ecxr; !analyze -v; ~*kb; lm; q`""
        $debugger = Start-Process -FilePath $Cdb -ArgumentList $arguments -PassThru -NoNewWindow `
            -RedirectStandardInput $empty -RedirectStandardOutput $output -RedirectStandardError $errors
        [void]$debugger.Handle
        if (-not $debugger.WaitForExit(180000)) {
            Write-Host '::warning::dump analysis timed out; the output below may be partial.'
        }
        Stop-Tree $debugger
        Write-CrashSection (Read-SharedText $output)
    }
}

function Invoke-DownloadWithRetry {
    param([string]$Url, [string]$Path, [int]$Seconds, [int]$MaxAttempts = 4)
    for ($attempt = 1; $attempt -le $MaxAttempts; $attempt++) {
        Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
        try {
            Invoke-WebRequest -Uri $Url -OutFile $Path -TimeoutSec $Seconds
            return
        } catch {
            Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
            Write-Host "[download] $(Split-Path -Leaf $Path) attempt $attempt/$MaxAttempts failed: $($_.Exception.Message)"
            if ($attempt -eq $MaxAttempts) { throw }
            Start-Sleep -Seconds (5 * $attempt)
        }
    }
}

function Install-LatestWebView {
    $before = Get-WebViewVersion
    $setup = Join-Path $work 'MicrosoftEdgeWebview2Setup.exe'
    Invoke-DownloadWithRetry -Url 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -Path $setup -Seconds 120
    $signature = Get-AuthenticodeSignature -LiteralPath $setup
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '(?:^|,\s*)O=Microsoft Corporation(?:,|$)') {
        Remove-Item -LiteralPath $setup -Force -ErrorAction SilentlyContinue
        throw 'The WebView2 bootstrapper is not signed by Microsoft.'
    }
    $code = Invoke-Checked $setup '/silent /install' 420 'The WebView2 bootstrapper'
    $after = Get-WebViewVersion
    Write-Host "WebView2 bootstrapper exit $(Format-Code $code); version before=$before after=$after"
    if ($before -eq $after) {
        Write-Host '::warning::WebView2 version did not change, so this arm ran the same runtime as control.'
    }
}

function Stop-Audio {
    $script:audioBefore = @(Get-Service -Name $audioNames -ErrorAction SilentlyContinue | ForEach-Object {
        @{ Name = $_.Name; Status = "$($_.Status)"; StartType = "$($_.StartType)" }
    })
    foreach ($service in $script:audioBefore) {
        Write-Host "audio before: $($service.Name) status=$($service.Status) start=$($service.StartType)"
    }
    $missing = @($audioNames | Where-Object { $_ -notin @($script:audioBefore | ForEach-Object { $_.Name }) })
    if ($missing.Count -gt 0) {
        Write-Host "::warning::audio service not present on this runner: $($missing -join ', ')."
    }
    $stopped = @($script:audioBefore | Where-Object { $_.Status -eq 'Stopped' } | ForEach-Object { $_.Name })
    if ($stopped.Count -gt 0) {
        Write-Host "::warning::$($stopped -join ', ') already stopped before being disabled, so this arm may not differ from control in audio."
    }
    # Disabled as well as stopped, so device enumeration cannot start them again.
    foreach ($service in $script:audioBefore) {
        Set-Service -Name $service.Name -StartupType Disabled
        Stop-Service -Name $service.Name -Force
    }
    Write-AudioState
}

function Write-AudioState {
    $state = (Get-Service -Name $audioNames -ErrorAction SilentlyContinue | ForEach-Object { "$($_.Name)=$($_.Status)" }) -join ' '
    Write-Host "audio services: $state"
}

function Restore-Audio {
    # Dependency order: Audiosrv cannot start before AudioEndpointBuilder.
    foreach ($name in @('AudioEndpointBuilder', 'Audiosrv')) {
        $service = $script:audioBefore | Where-Object { $_.Name -eq $name }
        if (-not $service) { continue }
        try {
            Set-Service -Name $name -StartupType $service.StartType
            if ($service.Status -eq 'Running') { Start-Service -Name $name }
        } catch {
            Write-Host "::warning::could not restore $name"
        }
    }
}

$installed = $false
try {
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $dumpDir | Out-Null

    # /D= must be the last argument and unquoted.
    $installed = $true
    $code = Invoke-Checked $installer.FullName "/S /D=$installDir" 600 'The installer'
    if ($code -ne 0) { throw "Installer exited with code $code." }
    foreach ($name in @('voicetypr.exe', 'voicetypr.pdb')) {
        if (-not (Test-Path -LiteralPath (Join-Path $installDir $name))) { throw "$name was not installed." }
    }
    Write-Host "WebView2 runtime: $(Get-WebViewVersion)"
    Set-Seed

    $cdb = Install-Cdb
    if ($Arm -eq 'pageheap' -and -not $cdb) {
        throw 'The pageheap arm needs cdb.exe, which was not found or installed. No launches were run.'
    }

    New-Item -Path $werKey -Force | Out-Null
    New-ItemProperty -Path $werKey -Name 'DumpFolder' -PropertyType ExpandString -Value $dumpDir -Force | Out-Null
    New-ItemProperty -Path $werKey -Name 'DumpType' -PropertyType DWord -Value 2 -Force | Out-Null
    New-ItemProperty -Path $werKey -Name 'DumpCount' -PropertyType DWord -Value 2 -Force | Out-Null

    switch ($Arm) {
        'pageheap' {
            # Full page heap.
            New-Item -Path $ifeoKey -Force | Out-Null
            New-ItemProperty -Path $ifeoKey -Name 'GlobalFlag' -PropertyType DWord -Value 0x02000000 -Force | Out-Null
            New-ItemProperty -Path $ifeoKey -Name 'PageHeapFlags' -PropertyType DWord -Value 0x3 -Force | Out-Null
        }
        'webview2_latest' { Install-LatestWebView }
        'audio_stopped' { Stop-Audio }
    }

    while ($script:launches -lt $MaxLaunches -and $script:crashes -eq 0) {
        $script:launches++
        $started = Get-Date
        $result = if ($Arm -eq 'pageheap') { Invoke-DebuggedLaunch $cdb } else { Invoke-PlainLaunch }
        $script:exitCodes.Add($result.Code)
        Write-Host "launch $($script:launches): $($result.Code)"
        if ($result.Crashed) {
            $script:crashes++
            Write-Host "::warning::$Arm crashed on launch $($script:launches) with $($result.Code)"
            Write-CrashEvent $started
            Write-DumpAnalysis $cdb
        }
    }
    if ($Arm -eq 'audio_stopped') { Write-AudioState }
}
finally {
    # Dumps and debugger logs go first, so no later step can leave them behind.
    Get-Process -Name 'cdb', 'voicetypr' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 1
    Remove-Item -LiteralPath $dumpDir -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -Path (Join-Path $work 'cdb.*') -Force -ErrorAction SilentlyContinue

    Remove-Item -Path $ifeoKey -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -Path $werKey -Recurse -Force -ErrorAction SilentlyContinue
    Restore-Audio

    $codes = ($script:exitCodes | Group-Object | ForEach-Object { "$($_.Name):$($_.Count)" }) -join ','
    Write-Host "ARM=$Arm launches=$($script:launches) crashes=$($script:crashes) exit_codes=$codes webview2=$(Get-WebViewVersion)"

    if ($installed) {
        $uninstaller = Join-Path $installDir 'uninstall.exe'
        if (Test-Path -LiteralPath $uninstaller) {
            try { Invoke-Checked $uninstaller "/S _?=$installDir" 300 'The uninstaller' | Out-Null } catch { Write-Host 'uninstall failed' }
        }
    }
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
