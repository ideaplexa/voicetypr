$ErrorActionPreference = 'Stop'
$temp = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { $env:TEMP }
$root = Join-Path $temp ("ivybridge-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $root | Out-Null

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

# Every phase is timed and bounded so a hang names its phase instead of
# silently consuming the caller's whole step timeout.
function Invoke-Bounded {
  param([string]$Label, [string]$File, [string[]]$Arguments, [int]$Seconds)
  $psi = [Diagnostics.ProcessStartInfo]::new($File)
  foreach ($argument in $Arguments) { $psi.ArgumentList.Add($argument) }
  $psi.UseShellExecute = $false
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.WorkingDirectory = $root
  Write-Host "[$Label] start (limit ${Seconds}s)"
  $watch = [Diagnostics.Stopwatch]::StartNew()
  $process = [Diagnostics.Process]::Start($psi)
  $stdout = $process.StandardOutput.ReadToEndAsync()
  $stderr = $process.StandardError.ReadToEndAsync()
  $finished = $process.WaitForExit($Seconds * 1000)
  if (-not $finished) { $process.Kill($true) }
  $process.WaitForExit()
  $tail = (($stderr.Result.Trim() -split "`r?`n") | Select-Object -Last 20) -join "`n"
  if ($tail) { Write-Host "[$Label] stderr tail:`n$tail" }
  if (-not $finished) { throw "[$Label] timed out after ${Seconds}s" }
  Write-Host ("[{0}] exit {1} after {2:n1}s" -f $Label, $process.ExitCode, $watch.Elapsed.TotalSeconds)
  [pscustomobject]@{ ExitCode = $process.ExitCode; Output = $stdout.Result }
}

Write-Host "Runner: $([Environment]::OSVersion.VersionString)"
$archive = Join-Path $root 'sde.tar.xz'
Get-Pinned -Url $env:SDE_URL -Sha256 $env:SDE_SHA256 -Path $archive -Seconds 180
# windows-2022's bsdtar has no liblzma and hangs on .xz, so 7-Zip removes the xz layer.
$unxz = Invoke-Bounded -Label 'unxz' -File '7z' -Arguments @('x', '-y', '-bd', $archive, "-o$root") -Seconds 180
if ($unxz.ExitCode -ne 0) { throw "SDE xz extraction failed: $($unxz.ExitCode)" }
$extract = Invoke-Bounded -Label 'extract' -File 'tar' -Arguments @('-xf', 'sde.tar', '-C', $root) -Seconds 180
if ($extract.ExitCode -ne 0) { throw "SDE extraction failed: $($extract.ExitCode)" }
# 10.13.1 ships sde.exe (not sde64.exe); keep its kit layout intact.
$sde = Join-Path $root 'sde-external-10.13.1-2026-07-28-win/sde.exe'
if (-not (Test-Path -LiteralPath $sde)) { throw 'Missing Intel SDE executable' }
$exe = $env:VOICETYPR_EXECUTABLE
if (-not (Test-Path -LiteralPath $exe)) { throw 'Missing built app executable' }
# A console parent (cmd.exe, SDE) must not swallow CLI output that the caller redirected.
$piped = Invoke-Bounded -Label 'cmd-pipe' -File $env:ComSpec -Arguments @('/d', '/c', [IO.Path]::GetFullPath($exe), '--version') -Seconds 60
if ($piped.ExitCode -ne 0 -or $piped.Output.Trim() -notmatch '^voicetypr \S+$') {
  throw "cmd /c --version did not reach the caller's pipe: exit $($piped.ExitCode)"
}

$jfk = Join-Path $root 'jfk.wav'
Get-Pinned -Url $env:JFK_URL -Sha256 $env:JFK_SHA256 -Path $jfk -Seconds 60
# One second of 16 kHz mono PCM16 digital silence, not synthetic speech.
$silence = Join-Path $root 'silence.wav'
$writer = [IO.BinaryWriter]::new([IO.File]::Create($silence))
try {
  $writer.Write([Text.Encoding]::ASCII.GetBytes('RIFF'))
  $writer.Write([uint32]32036)
  $writer.Write([Text.Encoding]::ASCII.GetBytes('WAVEfmt '))
  $writer.Write([uint32]16)
  $writer.Write([uint16]1)
  $writer.Write([uint16]1)
  $writer.Write([uint32]16000)
  $writer.Write([uint32]32000)
  $writer.Write([uint16]2)
  $writer.Write([uint16]16)
  $writer.Write([Text.Encoding]::ASCII.GetBytes('data'))
  $writer.Write([uint32]32000)
  $writer.Write([byte[]]::new(32000))
} finally {
  $writer.Dispose()
}

# Never read or mutate a runner's existing app settings or model cache.
$env:HOME = Join-Path $root 'home'
$env:USERPROFILE = $env:HOME
$env:APPDATA = Join-Path $root 'appdata'
$env:LOCALAPPDATA = Join-Path $root 'localappdata'
New-Item -ItemType Directory -Path $env:HOME, $env:APPDATA, $env:LOCALAPPDATA | Out-Null
# A system binary first: separates "SDE cannot run on this runner" from an app hang.
$sanity = Invoke-Bounded -Label 'sde-sanity' -File $sde -Arguments @('-ivb', '--', $env:ComSpec, '/d', '/c', 'ver') -Seconds 180
if ($sanity.ExitCode -ne 0) { throw "Intel SDE cannot run a system binary on this runner: $($sanity.ExitCode)" }

$version = Invoke-Bounded -Label 'version' -File $sde -Arguments @('-ivb', '-chip_check_die', '1', '--', $exe, '--version') -Seconds 300
if ($version.ExitCode -ne 0) {
  throw "Ivy Bridge --version failed: $($version.ExitCode) (including illegal-instruction 0xC000001D)"
}
if ($version.Output.Trim() -notmatch '^voicetypr \S+$') {
  throw 'Ivy Bridge --version did not return the app version'
}
foreach ($clip in @(@{ Label = 'silence'; File = $silence }, @{ Label = 'JFK'; File = $jfk })) {
  $run = Invoke-Bounded -Label "vad-$($clip.Label)" -File $sde -Arguments @('-ivb', '-chip_check_die', '1', '--', $exe, 'vad', 'analyze', '--file', $clip.File, '--shadow', '--json') -Seconds 240
  if ($run.ExitCode -ne 0) {
    throw "Ivy Bridge $($clip.Label) VAD failed: $($run.ExitCode) (including illegal-instruction 0xC000001D)"
  }
  $result = $run.Output | ConvertFrom-Json -ErrorAction Stop
  if ($result.mode -ne 'shadow' -or @($result.runs).Count -ne 1 -or $result.runs[0].status -ne 'runtime_unsupported') {
    throw "Ivy Bridge $($clip.Label) VAD must report runtime_unsupported"
  }
}
Write-Host 'OK: Ivy Bridge --version and both shadow VAD inputs passed.'
