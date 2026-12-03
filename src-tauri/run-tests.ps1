# PowerShell script to run Rust tests on Windows with proper manifest
# This fixes the TaskDialogIndirect entry point not found error
# See: https://github.com/tauri-apps/tauri/issues/13419

param(
    [string]$TestFilter = "",
    [switch]$NoCapture,
    [switch]$IgnoredOnly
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

Set-Content -Path $manifestPath -Value $manifestContent -Encoding UTF8

# Build tests first. Take the test executables from cargo's structured output of
# THIS build (not a filename glob over the target dir), so an empty or stale
# selection cannot pass silently. Diagnostics are rendered to stderr; stdout is JSON.
Write-Host "Building tests..." -ForegroundColor Cyan
$buildArgs = @("test", "--workspace", "--no-run", "--message-format=json-render-diagnostics")
if ($TestFilter) {
    $buildArgs += $TestFilter
}
$cargoMessages = & cargo $buildArgs

if ($LASTEXITCODE -ne 0) {
    Write-Host "Build failed!" -ForegroundColor Red
    exit $LASTEXITCODE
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

$expectedSuites = @("voicetypr_lib", "keytrigger")
$builtSuites = @($testArtifacts | ForEach-Object { $_.target.name })
$missingSuites = @($expectedSuites | Where-Object { $builtSuites -notcontains $_ })
if ($missingSuites.Count -gt 0) {
    Write-Host "Expected test suites missing from cargo output: $($missingSuites -join ', ')" -ForegroundColor Red
    exit 1
}

Write-Host "Test executables: $($testExes.Count) ($($builtSuites -join ', '))" -ForegroundColor Cyan

# Use mt.exe to embed manifest (from Windows SDK)
$mtExe = "C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\mt.exe"
if (-not (Test-Path $mtExe)) {
    # Try older SDK version
    $mtExe = "C:\Program Files (x86)\Windows Kits\10\bin\10.0.22621.0\x64\mt.exe"
}
if (-not (Test-Path $mtExe)) {
    Write-Host "mt.exe not found in Windows SDK; cannot embed the test manifest" -ForegroundColor Red
    exit 1
}

foreach ($exe in $testExes) {
    Write-Host "Embedding manifest into $($exe.Name)..." -ForegroundColor Yellow
    & $mtExe -manifest $manifestPath -outputresource:"$($exe.FullName);1" 2>$null
    if ($LASTEXITCODE -ne 0) {
        Write-Host "  Manifest embedding failed for $($exe.Name) (exit $LASTEXITCODE)" -ForegroundColor Red
        exit 1
    }
    Write-Host "  Manifest embedded successfully" -ForegroundColor Green
}

# Run the manifest-embedded test exes DIRECTLY. Using `cargo test` here re-links the
# binaries (build.rs re-embeds its own resource via embed-resource), which DROPS the
# Common-Controls manifest and reintroduces the STATUS_ENTRYPOINT_NOT_FOUND /
# TaskDialogIndirect failure. Running the exes directly preserves the embedded manifest.
Write-Host "Running tests..." -ForegroundColor Cyan
$failed = 0
foreach ($exe in $testExes) {
    Write-Host "  Running $($exe.Name)..." -ForegroundColor Cyan
    $runArgs = @()
    if ($TestFilter) { $runArgs += $TestFilter }
    if ($IgnoredOnly) { $runArgs += "--ignored" }
    if ($NoCapture) { $runArgs += "--nocapture" }
    & $exe.FullName @runArgs
    if ($LASTEXITCODE -ne 0) { $failed = 1 }
}
exit $failed
