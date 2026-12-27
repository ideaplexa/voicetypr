# PowerShell script to run Rust tests on Windows with proper manifest
# This fixes the TaskDialogIndirect entry point not found error
# See: https://github.com/tauri-apps/tauri/issues/13419

param(
    [string]$TestFilter = "",
    [switch]$NoCapture,
    [switch]$IgnoredOnly,
    [string]$VerifiedOrtDll = "",
    # Optional launcher for each test exe, e.g. Intel SDE: @('sde.exe', '-hsw', '--')
    [string[]]$Wrapper = @(),
    # Reuse only the JSON from an earlier successful invocation in the same CI job.
    [string]$ArtifactFile = "",
    [switch]$NoBuild,
    # Build only the voicetypr_lib unit-test target instead of the entire workspace.
    [switch]$LibOnly
)

$ErrorActionPreference = "Stop"

# Create manifest file if it doesn't exist
$manifestPath = "$PSScriptRoot\test-manifest.xml"
$manifestContent = @"
<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
        type="win32"
        name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0"
        processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df"
        language="*"
      />
    </dependentAssembly>
  </dependency>
</assembly>
"@

Set-Content -LiteralPath $manifestPath -Value $manifestContent -Encoding UTF8

# Build tests first. Take the test executables from cargo's structured output of
# THIS build (not a filename glob over the target dir), so an empty or stale
# selection cannot pass silently. Diagnostics are rendered to stderr; stdout is JSON.
if ($NoBuild) {
    if (-not $ArtifactFile) { throw '-NoBuild requires -ArtifactFile from this job.' }
    $cargoMessages = Get-Content -LiteralPath $ArtifactFile -Encoding UTF8
} else {
    Write-Host "Building tests..." -ForegroundColor Cyan
    $buildArgs = if ($LibOnly) {
        @("test", "--lib", "--locked", "--no-run", "--message-format=json-render-diagnostics")
    } else {
        @("test", "--workspace", "--no-run", "--message-format=json-render-diagnostics")
    }
    if ($TestFilter) { $buildArgs += $TestFilter }
    $cargoMessages = & cargo $buildArgs
    if ($LASTEXITCODE -ne 0) {
        Write-Host "Build failed!" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

$testArtifacts = @(
    $cargoMessages |
        Where-Object { $_ -like '{*' } |
        ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { $_.reason -eq "compiler-artifact" -and $_.profile.test -and $_.executable }
)
$testExes = @($testArtifacts | ForEach-Object { Get-Item -LiteralPath $_.executable })

if ($testExes.Count -eq 0) {
    Write-Host "cargo reported no test executables" -ForegroundColor Red
    exit 1
}

$rootManifest = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot "Cargo.toml"))
$cratesDir = Join-Path $PSScriptRoot "crates"
$expectedSuites = if ($LibOnly) {
    @(
        @{ Manifest = $rootManifest; Target = "voicetypr_lib" }
    )
} else {
    @(
        @{ Manifest = $rootManifest; Target = "voicetypr_lib" },
        @{ Manifest = [IO.Path]::GetFullPath((Join-Path $cratesDir "keytrigger/Cargo.toml")); Target = "keytrigger" },
        @{ Manifest = [IO.Path]::GetFullPath((Join-Path $cratesDir "transcript-text/Cargo.toml")); Target = "transcript_text" },
        @{ Manifest = [IO.Path]::GetFullPath((Join-Path $cratesDir "voicetypr-cloud-stt/Cargo.toml")); Target = "voicetypr_cloud_stt" },
        @{ Manifest = [IO.Path]::GetFullPath((Join-Path $cratesDir "voicetypr-core/Cargo.toml")); Target = "voicetypr_core" },
        @{ Manifest = [IO.Path]::GetFullPath((Join-Path $cratesDir "vulkan-device-select/Cargo.toml")); Target = "vulkan_device_select" }
    )
}
$missingSuites = @($expectedSuites | Where-Object {
    $suite = $_
    -not ($testArtifacts | Where-Object {
        [IO.Path]::GetFullPath($_.manifest_path) -eq $suite.Manifest -and $_.target.name -eq $suite.Target
    })
} | ForEach-Object { $_.Target })
if ($missingSuites.Count -gt 0) {
    Write-Host "Expected test suites missing from cargo output: $($missingSuites -join ', ')" -ForegroundColor Red
    exit 1
}

Write-Host "Test executables: $($testExes.Count) ($(@($testArtifacts | ForEach-Object { $_.target.name }) -join ', '))" -ForegroundColor Cyan

# Only the voicetypr package's test executables link Tauri and need the
# Common-Controls manifest; the standalone workspace crates run as built.
$manifestExes = @(
    $testArtifacts |
        Where-Object { [IO.Path]::GetFullPath($_.manifest_path) -eq $rootManifest } |
        ForEach-Object { Get-Item -LiteralPath $_.executable }
)

# Find mt.exe (Windows SDK): PATH first, then the newest x64 SDK under the registered Kits root.
$mtExe = (Get-Command mt.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
if (-not $mtExe) {
    $kitsRoot = (Get-ItemProperty -LiteralPath "HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots" -Name KitsRoot10 -ErrorAction SilentlyContinue).KitsRoot10
    if (-not $kitsRoot) { $kitsRoot = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10" }
    $kitsBin = Join-Path $kitsRoot "bin"
    if (Test-Path -LiteralPath $kitsBin) {
        $mtExe = Get-ChildItem -LiteralPath $kitsBin -Directory |
            Where-Object { $_.Name -as [version] } |
            Sort-Object { [version]$_.Name } -Descending |
            ForEach-Object { Join-Path $_.FullName "x64\mt.exe" } |
            Where-Object { Test-Path -LiteralPath $_ } |
            Select-Object -First 1
    }
}
if (-not $mtExe) {
    Write-Host "mt.exe not found in PATH or the Windows SDK; cannot embed the test manifest" -ForegroundColor Red
    exit 1
}

# Run the Tauri tests from private copies. mt.exe edits its target in place,
# and Cargo must retain its original binaries. Keep the verified ORT DLL beside
# the copy only for the test that needs it.
Write-Host "Running tests..." -ForegroundColor Cyan
$failed = 0
foreach ($exe in $testExes) {
    Write-Host "  Running $($exe.Name)..." -ForegroundColor Cyan
    $runArgs = @()
    if ($TestFilter) { $runArgs += $TestFilter }
    if ($IgnoredOnly) { $runArgs += "--ignored" }
    if ($NoCapture) { $runArgs += "--nocapture" }
    $runPath = $exe.FullName
    $stage = $null
    try {
        if ($exe.FullName -in $manifestExes.FullName) {
            $stage = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString('N')))
            $runPath = Join-Path $stage.FullName $exe.Name
            Copy-Item -LiteralPath $exe.FullName -Destination $runPath
            & $mtExe -manifest $manifestPath "-outputresource:$runPath;1" 2>$null
            if ($LASTEXITCODE -ne 0) {
                throw "Manifest embedding failed for $($exe.Name) (exit $LASTEXITCODE)"
            }
            if ($VerifiedOrtDll) {
                Copy-Item -LiteralPath $VerifiedOrtDll -Destination (Join-Path $stage.FullName 'onnxruntime.dll')
            }
        }
        if ($Wrapper.Count -gt 0) {
            $launcherArgs = @($Wrapper | Select-Object -Skip 1)
            & $Wrapper[0] @launcherArgs $runPath @runArgs
        } else {
            & $runPath @runArgs
        }
        if ($LASTEXITCODE -ne 0) { $failed = 1 }
    } finally {
        if ($stage) {
            # Brief antivirus/loader handles on newly manifest-edited test exes on windows-2022
            # can reject immediate deletion; retry briefly and never fail a passing test run on temp cleanup.
            for ($attempt = 0; $attempt -lt 5 -and (Test-Path -LiteralPath $stage.FullName); $attempt++) {
                try {
                    Remove-Item -LiteralPath $stage.FullName -Recurse -Force -ErrorAction Stop
                } catch {
                    if ($attempt -lt 4) { Start-Sleep -Milliseconds 250 }
                }
            }
            if (Test-Path -LiteralPath $stage.FullName) {
                Remove-Item -LiteralPath $stage.FullName -Recurse -Force -ErrorAction SilentlyContinue
            }
        }
    }
}
if ($ArtifactFile -and -not $NoBuild -and -not $failed) {
    Set-Content -LiteralPath $ArtifactFile -Value $cargoMessages -Encoding UTF8
}
exit $failed
