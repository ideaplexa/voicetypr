param(
    [Parameter(Mandatory = $true)][string]$Model,
    [Parameter(Mandatory = $true)][string]$Corpus,
    [Parameter(Mandatory = $true)][string]$Output
)
$ErrorActionPreference = "Stop"
function Quote-Argument([string]$Value) {
    '"' + ($Value -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"'
}
try {
    $exe = Join-Path $PSScriptRoot "voicetypr-speech-spike.exe"
    $pin = "59e7b5f225839bb9514dc4e50babcbbe1335f5e360a7c6eac33bc68fa7d44371"
    if ((Get-FileHash -Algorithm SHA256 $exe).Hash.ToLowerInvariant() -ne $pin) {
        throw "EXE_HASH"
    }
    $provenance = Get-Content -Raw (Join-Path $PSScriptRoot "MODEL.json") | ConvertFrom-Json
    if ((Get-FileHash -Algorithm SHA256 $Model).Hash.ToLowerInvariant() -ne $provenance.converted_sha256) {
        throw "MODEL_HASH"
    }
    $rows = @(Get-Content -Encoding UTF8 (Join-Path $Corpus "manifest.jsonl") | ForEach-Object { $_ | ConvertFrom-Json })
    $manifest = [IO.Path]::GetFullPath("$Output.inputs.jsonl")
    if ($rows.Count -ne 100 -or (Test-Path $manifest)) {
        throw "INPUT_COUNT_OR_MANIFEST_EXISTS"
    }
    foreach ($threadCount in @(3, 8)) {
        if (Test-Path "$Output.threads-$threadCount.jsonl") { throw "OUTPUT_EXISTS" }
    }
    if (@($rows.file | Sort-Object -Unique).Count -ne 100) { throw "DUPLICATE_INPUT" }
    $i = 0
    $lines = @($rows | ForEach-Object {
        $item = @{
            id = $i
            wav = [IO.Path]::GetFullPath((Join-Path $Corpus $_.file))
            file = $_.file
            lang = $_.lang
        }
        $i++
        $item | ConvertTo-Json -Compress
    })
    [IO.File]::WriteAllText($manifest, (($lines -join "`n") + "`n"), [Text.UTF8Encoding]::new($false))
    $previous = $null
    foreach ($threadCount in @(3, 8)) {
        $resultFile = [IO.Path]::GetFullPath("$Output.threads-$threadCount.jsonl")
        $process = [Diagnostics.Process]::new()
        $process.StartInfo.FileName = $exe
        $process.StartInfo.UseShellExecute = $false
        $process.StartInfo.CreateNoWindow = $true
        $process.StartInfo.RedirectStandardOutput = $true
        $process.StartInfo.RedirectStandardError = $true
        $arguments = @("cpu", "rust", [IO.Path]::GetFullPath($Model), $manifest, $resultFile, "--threads", "$threadCount")
        $process.StartInfo.Arguments = ($arguments | ForEach-Object { Quote-Argument $_ }) -join " "
        $started = $false
        try {
            $started = $process.Start()
            if (-not $started) { throw "INFERENCE_START" }
            $stdout = $process.StandardOutput.ReadToEndAsync()
            $stderr = $process.StandardError.ReadToEndAsync()
            if (-not $process.WaitForExit(20 * 60 * 1000)) { throw "INFERENCE_TIMEOUT" }
            if ($process.ExitCode -ne 0) { throw "INFERENCE_FAILED" }
            try {
                $nativeSummary = $stdout.Result | ConvertFrom-Json
            } catch {
                throw "NATIVE_SUMMARY"
            }
            if ($nativeSummary.status -ne "OK" -or $nativeSummary.threads -ne $threadCount -or
                $null -eq $nativeSummary.load_ms -or $null -eq $nativeSummary.native_load_ms -or
                $null -eq $nativeSummary.first_inference_ms -or $nativeSummary.load_ms -le 0 -or
                $nativeSummary.native_load_ms -lt 0 -or $nativeSummary.first_inference_ms -le 0) {
                throw "NATIVE_SUMMARY"
            }
        } finally {
            if ($started -and -not $process.HasExited) {
                $process.Kill()
                $process.WaitForExit()
            }
            $process.Dispose()
        }
        $results = @(Get-Content -Encoding UTF8 $resultFile | ForEach-Object { $_ | ConvertFrom-Json })
        if ($results.Count -ne 100) { throw "INCOMPLETE_RUN" }
        $sameTokens = 0
        for ($index = 0; $index -lt 100; $index++) {
            $result = $results[$index]
            if ($result.id -ne $index -or $result.file -cne $rows[$index].file -or
                $result.lang -cne $rows[$index].lang -or $result.status -ne "OK" -or
                $result.threads -ne $threadCount -or $result.backend -ne "cpu" -or
                $result.decoder -ne "rust" -or $result.model_sha256 -ne $provenance.converted_sha256 -or
                $result.audio_sha256 -notmatch '^[0-9a-f]{64}$' -or
                $result.tokens -isnot [System.Array] -or
                $result.audio_ms -le 0 -or $result.processing_ms -le 0 -or
                $null -eq $result.wall_ms -or $result.wall_ms -le 0) {
                throw "ROW_MISMATCH"
            }
            if ($null -ne $previous) {
                if ($result.audio_sha256 -ne $previous[$index].audio_sha256) { throw "AUDIO_MISMATCH" }
                if (($result.tokens -join ",") -ceq ($previous[$index].tokens -join ",")) {
                    $sameTokens++
                }
            }
        }
        $rtf = @($results | ForEach-Object { $_.processing_ms / $_.audio_ms } | Sort-Object)
        $wallRtf = @($results | ForEach-Object { $_.wall_ms / $_.audio_ms } | Sort-Object)
        @{
            status = "OK"
            clips = $results.Count
            threads = $threadCount
            load_ms = [double]$nativeSummary.load_ms
            native_load_ms = [double]$nativeSummary.native_load_ms
            first_inference_ms = [double]$nativeSummary.first_inference_ms
            median_inference_rtf = ($rtf[49] + $rtf[50]) / 2
            median_cli_wall_rtf = ($wallRtf[49] + $wallRtf[50]) / 2
            onnx_app_wall_reference_rtf = 0.111
            onnx_processing_reference_rtf = 0.0994
            app_wall_target_rtf = 0.0852
            comparable_to_app_wall = $false
            matched_thread_control_available = $false
            tokens_identical_to_previous_profile = $(if ($null -eq $previous) { $null } else { $sameTokens })
        } | ConvertTo-Json -Compress
        $previous = $results
    }
} catch {
    $known = @("EXE_HASH", "MODEL_HASH", "INPUT_COUNT_OR_MANIFEST_EXISTS", "OUTPUT_EXISTS",
        "DUPLICATE_INPUT", "INFERENCE_START", "INFERENCE_TIMEOUT", "INFERENCE_FAILED",
        "NATIVE_SUMMARY", "INCOMPLETE_RUN", "ROW_MISMATCH", "AUDIO_MISMATCH")
    $code = $(if ($known -contains $_.Exception.Message) { $_.Exception.Message } else { "IO_OR_PROCESS" })
    Write-Output "WINDOWS_SPIKE_FAILED $code RETRY_WITH_NEW_OUTPUT_PREFIX"
    exit 1
}
