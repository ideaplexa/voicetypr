$ErrorActionPreference = 'Stop'

function Only-Installer($directory) {
    $files = @(Get-ChildItem -LiteralPath (Join-Path $directory 'release/bundle/nsis') -Filter '*.exe')
    if ($files.Count -ne 1) { throw 'Expected exactly one NSIS installer.' }
    return $files[0]
}

$base = 'd7a880e5eb4db78270d22343223e0afc52fceecc'
$repo = (Get-Location).Path
$head = (git rev-parse HEAD).Trim()
if ($LASTEXITCODE -ne 0) { throw 'Cannot identify pilot build.' }
$target = $env:CARGO_TARGET_DIR
$after = Only-Installer $target
$scratch = Join-Path $env:RUNNER_TEMP 'own-parakeet-installer-base'
git worktree add --detach $scratch $base
if ($LASTEXITCODE -ne 0) { throw 'Cannot create the exact base worktree.' }

try {
    foreach ($asset in @('sidecar/whisper-vulkan/dist', 'sidecar/local-polish/dist', 'src-tauri/windows/resources/vcredist')) {
        Copy-Item -LiteralPath (Join-Path $repo $asset) -Destination (Join-Path $scratch $asset) -Recurse
    }
    Push-Location $scratch
    try {
        pnpm install --frozen-lockfile
        if ($LASTEXITCODE -ne 0) { throw 'Base dependencies could not be installed.' }
        $env:RUSTFLAGS = "$env:RUSTFLAGS -C target-feature=+crt-static -C link-arg=/PDBALTPATH:%_PDB%".Trim()
        $env:VOICETYPR_MAIN_MAP = ([IO.Path]::GetFullPath($target).Replace('\', '/') + '/voicetypr.map')
        $beforePath = Join-Path $env:RUNNER_TEMP 'own-parakeet-head-nsis.exe'
        try {
            Move-Item -LiteralPath $after.FullName -Destination $beforePath
            pnpm tauri build --bundles nsis --ci --config src-tauri/tauri.windows.conf.json --config src-tauri/tauri.windows.local-polish.conf.json
            if ($LASTEXITCODE -ne 0) { throw 'Exact-base Tauri installer failed.' }
            $before = Only-Installer $target
            $data = [ordered]@{
                base_sha = $base
                head_sha = $head
                base_bytes = $before.Length
                head_bytes = (Get-Item -LiteralPath $beforePath).Length
            }
            $data.delta_bytes = $data.head_bytes - $data.base_bytes
            $data | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $env:RUNNER_TEMP 'own-parakeet-installer-size.json')
            Write-Host "Own Parakeet installer delta: $($data.delta_bytes) bytes."
        } finally {
            if (Test-Path -LiteralPath $beforePath) {
                Remove-Item -LiteralPath $after.FullName -ErrorAction SilentlyContinue
                Move-Item -LiteralPath $beforePath -Destination $after.FullName
            }
        }
    } finally {
        Pop-Location
    }
} finally {
    git worktree remove --force $scratch
}
