$ErrorActionPreference = 'Stop'
$temp = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { $env:TEMP }
$root = Join-Path $temp ("haswell-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $root | Out-Null
$phrase = 'ask not what your country can do for you'

function Get-Pinned {
  param([string]$Url, [string]$Sha256, [string]$Path, [int]$Seconds, [int]$MaxAttempts = 4)
  $name = Split-Path -Leaf $Path
  $watch = [Diagnostics.Stopwatch]::StartNew()
  # Only the transfer is retried; a hash mismatch below fails immediately.
  for ($attempt = 1; $attempt -le $MaxAttempts; $attempt++) {
    Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
    try {
      Invoke-WebRequest -Uri $Url -OutFile $Path -TimeoutSec $Seconds
      break
    } catch {
      Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
      Write-Host "[download] $name attempt $attempt/$MaxAttempts failed: $($_.Exception.Message)"
      if ($attempt -eq $MaxAttempts) { throw }
      Start-Sleep -Seconds (5 * $attempt)
    }
  }
  if ((Get-FileHash $Path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $Sha256) {
    Remove-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
    throw "SHA-256 mismatch for $name"
  }
  Write-Host ("[download] {0} in {1:n1}s" -f $name, $watch.Elapsed.TotalSeconds)
}

# Every phase is bounded so a hang names its phase instead of consuming the step timeout.
function Invoke-Bounded {
  param([string]$Label, [string]$File, [string[]]$Arguments, [int]$Seconds, [string]$Stdin = $null, [hashtable]$Environment = @{})
  $psi = [Diagnostics.ProcessStartInfo]::new($File)
  foreach ($argument in $Arguments) { $psi.ArgumentList.Add($argument) }
  $psi.UseShellExecute = $false
  $psi.RedirectStandardInput = $null -ne $Stdin
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.WorkingDirectory = $root
  foreach ($name in $Environment.Keys) { $psi.Environment[$name] = $Environment[$name] }
  Write-Host "[$Label] start (limit ${Seconds}s)"
  $watch = [Diagnostics.Stopwatch]::StartNew()
  $process = [Diagnostics.Process]::Start($psi)
  $stdout = $process.StandardOutput.ReadToEndAsync()
  $stderr = $process.StandardError.ReadToEndAsync()
  if ($null -ne $Stdin) {
    $process.StandardInput.Write($Stdin)
    $process.StandardInput.Close()
  }
  $finished = $process.WaitForExit($Seconds * 1000)
  if (-not $finished) { $process.Kill($true) }
  $process.WaitForExit()
  $tail = (($stderr.Result.Trim() -split "`r?`n") | Select-Object -Last 20) -join "`n"
  if ($tail) { Write-Host "[$Label] stderr tail:`n$tail" }
  if (-not $finished) { throw "[$Label] timed out after ${Seconds}s" }
  Write-Host ("[{0}] exit {1} after {2:n1}s" -f $Label, $process.ExitCode, $watch.Elapsed.TotalSeconds)
  [pscustomobject]@{ ExitCode = $process.ExitCode; Output = $stdout.Result }
}

$archive = Join-Path $root 'sde.tar.xz'
Get-Pinned -Url $env:SDE_URL -Sha256 $env:SDE_SHA256 -Path $archive -Seconds 180
# windows-2022's bsdtar has no liblzma and hangs on .xz, so 7-Zip removes the xz layer.
$unxz = Invoke-Bounded -Label 'unxz' -File '7z' -Arguments @('x', '-y', '-bd', $archive, "-o$root") -Seconds 180
if ($unxz.ExitCode -ne 0) { throw "SDE xz extraction failed: $($unxz.ExitCode)" }
$extract = Invoke-Bounded -Label 'extract' -File 'tar' -Arguments @('-xf', 'sde.tar', '-C', $root) -Seconds 180
if ($extract.ExitCode -ne 0) { throw "SDE extraction failed: $($extract.ExitCode)" }
$sde = Join-Path $root 'sde-external-10.13.1-2026-07-28-win/sde.exe'
if (-not (Test-Path -LiteralPath $sde)) { throw 'Missing Intel SDE executable' }

$jfk = Join-Path $root 'jfk.wav'
Get-Pinned -Url $env:JFK_URL -Sha256 $env:JFK_SHA256 -Path $jfk -Seconds 60
$model = Join-Path $root 'ggml-tiny.en.bin'
Get-Pinned -Url $env:MODEL_URL -Sha256 $env:MODEL_SHA256 -Path $model -Seconds 300

# -chip_check_die stops at the first instruction a Haswell does not have.
$haswell = @($sde, '-hsw', '-chip_check_die', '1', '--')
$sanity = Invoke-Bounded -Label 'sde-sanity' -File $sde -Arguments @('-hsw', '--', $env:ComSpec, '/d', '/c', 'ver') -Seconds 180
if ($sanity.ExitCode -ne 0) { throw "Intel SDE cannot run a system binary on this runner: $($sanity.ExitCode)" }

# The sidecar imports vulkan-1.dll. The pinned SDK action extracts the loader
# under runtime\x64 without putting it on PATH, so only this child gets it.
$sidecar = $env:VOICETYPR_SIDECAR
if (-not (Test-Path -LiteralPath $sidecar)) { throw 'Missing built Vulkan sidecar' }
$loaderDirs = @(@(
  if ($env:VULKAN_SDK) { Join-Path $env:VULKAN_SDK 'runtime\x64'; Join-Path $env:VULKAN_SDK 'Bin' }
  Join-Path $env:SystemRoot 'System32'
) | Where-Object { Test-Path -LiteralPath (Join-Path $_ 'vulkan-1.dll') })
if (-not $loaderDirs) { throw 'vulkan-1.dll not found in the Vulkan SDK runtime or System32' }
Write-Host "[sidecar] Vulkan loader from $($loaderDirs[0])"
$request = @(
  (@{ type = 'transcribe'; id = 1; model_path = $model; audio_path = $jfk; language = 'en'; translate = $false; initial_prompt = $null } | ConvertTo-Json -Compress),
  (@{ type = 'shutdown'; id = 2 } | ConvertTo-Json -Compress)
) -join "`n"

# (a) Fail-closed check: without VOICETYPR_SIDECAR_TEST_CPU_FALLBACK, a GPU-less
# runner must refuse with structured JSON `no_suitable_gpu` (even if an untrusted
# GGML_VK_VISIBLE_DEVICES is inherited).
$failClosedEnv = @{ PATH = "$($loaderDirs[0]);$env:PATH"; GGML_VK_VISIBLE_DEVICES = ' ' }
$failClosed = Invoke-Bounded -Label 'sidecar-fail-closed' -File $sde -Arguments (@($haswell | Select-Object -Skip 1) + $sidecar) -Seconds 300 -Stdin "$request`n" -Environment $failClosedEnv
if ($failClosed.ExitCode -eq -1073741515) { throw 'Haswell sidecar could not load a DLL (0xC0000135)' }
if ($failClosed.ExitCode -ne 0) { throw "Haswell fail-closed sidecar failed: $($failClosed.ExitCode)" }
$failClosedReply = $failClosed.Output -split "`r?`n" | Where-Object { $_ -like '{*' } | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.id -eq 1 }
if (-not $failClosedReply -or $failClosedReply.ok -ne $false -or $failClosedReply.type -ne 'error' -or $failClosedReply.code -ne 'no_suitable_gpu') {
  throw "Haswell sidecar did not fail closed with no_suitable_gpu: $($failClosedReply | ConvertTo-Json -Compress)"
}
Write-Host "[sidecar-fail-closed] refused cleanly with code=$($failClosedReply.code)"

# (b) Haswell ISA check: with the explicit CI-only fallback flag, verify the
# sidecar's compiled ggml/Whisper code transcribes JFK with zero illegal Haswell instructions.
$sidecarEnv = @{
  PATH = "$($loaderDirs[0]);$env:PATH"
  GGML_VK_VISIBLE_DEVICES = ' '
  VOICETYPR_SIDECAR_TEST_CPU_FALLBACK = '1'
}
$run = Invoke-Bounded -Label 'sidecar' -File $sde -Arguments (@($haswell | Select-Object -Skip 1) + $sidecar) -Seconds 900 -Stdin "$request`n" -Environment $sidecarEnv
if ($run.ExitCode -eq -1073741515) { throw 'Haswell sidecar could not load a DLL (0xC0000135)' }
if ($run.ExitCode -ne 0) { throw "Haswell sidecar failed: $($run.ExitCode) (including illegal-instruction 0xC000001D)" }
$reply = $run.Output -split "`r?`n" | Where-Object { $_ -like '{*' } | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.id -eq 1 }
if (-not $reply -or -not $reply.ok -or $reply.type -ne 'transcription') {
  throw "Haswell sidecar did not transcribe: $($reply | ConvertTo-Json -Compress)"
}
if ($reply.text.ToLowerInvariant() -notlike "*$phrase*") { throw "Haswell sidecar transcript is wrong: $($reply.text)" }
Write-Host "[sidecar] $($reply.text.Trim()) ($($reply.processing_duration_ms) ms)"

# The app's own engine (CPU-only on Windows), through the Rust test runner.
$env:VOICETYPR_TEST_WHISPER_MODEL = $model
$env:VOICETYPR_TEST_SPEECH_WAV = $jfk
$test = 'whisper::transcriber::tests::engine_transcribes_real_speech'
$watch = [Diagnostics.Stopwatch]::StartNew()
Push-Location src-tauri
try {
  $output = & ./run-tests.ps1 -LibOnly -TestFilter $test -IgnoredOnly -NoCapture -Wrapper $haswell *>&1 | ForEach-Object { "$_" }
  $exit = $LASTEXITCODE
} finally {
  Pop-Location
}
$output | Select-Object -Last 30 | ForEach-Object { Write-Host $_ }
Write-Host ("[engine] exit {0} after {1:n1}s" -f $exit, $watch.Elapsed.TotalSeconds)
if ($exit -ne 0) { throw "Haswell engine test failed: $exit (including illegal-instruction 0xC000001D)" }
if (-not ($output -match "test $([regex]::Escape($test)) \.\.\. ok")) { throw 'Haswell engine test did not run' }
Write-Host 'OK: the Vulkan sidecar and the app engine transcribed JFK on Haswell.'
