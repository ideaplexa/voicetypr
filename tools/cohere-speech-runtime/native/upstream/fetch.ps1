# Windows twin of fetch.sh: materialise the pinned, patched whisper.cpp ggml.
# Usage: fetch.ps1 <directory>
# Needs git and Python 3 on PATH. A verified directory is reused.
param([Parameter(Mandatory = $true)][string]$Destination)
$ErrorActionPreference = 'Stop'

$revision = '45acbbae461c975622bdb6093176b6ddabd1b9ff'
$patch = Join-Path $PSScriptRoot 'whisper.cpp-45acbba-cohere-metal.patch'
$patchSha256 = 'c6de32e5270e8a63c86f46dc6490d5b80ccccfa2df99eba022d9db284ada2d12'
$verify = Join-Path $PSScriptRoot '..\verify-resident-upstream.py'
$dest = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination)

function Invoke-Checked {
    param([string]$Program, [string[]]$Arguments)
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
}

if ((Get-FileHash -Algorithm SHA256 $patch).Hash -ne $patchSha256) { throw 'upstream patch hash mismatch' }

if (Test-Path (Join-Path $dest '.git')) {
    & python $verify $dest 1 2>$null
    if ($LASTEXITCODE -eq 0) { exit 0 }
}
if (Test-Path $dest) { throw "$dest exists and is not the verified upstream; remove it first" }
New-Item -ItemType Directory -Path $dest | Out-Null
Invoke-Checked git @('-C', $dest, 'init', '-q')
# The hashes are of LF files; keep Git for Windows from rewriting them.
Invoke-Checked git @('-C', $dest, 'config', 'core.autocrlf', 'false')
Invoke-Checked git @('-C', $dest, 'config', 'core.eol', 'lf')
Invoke-Checked git @('-C', $dest, 'fetch', '-q', '--depth', '1', 'https://github.com/ggml-org/whisper.cpp.git', $revision)
Invoke-Checked git @('-C', $dest, '-c', 'advice.detachedHead=false', 'checkout', '-q', 'FETCH_HEAD')
if ((git -C $dest rev-parse HEAD) -ne $revision) { throw 'upstream revision mismatch' }
Invoke-Checked git @('-C', $dest, 'apply', '--whitespace=nowarn', $patch)
Invoke-Checked python @($verify, $dest, '1')
