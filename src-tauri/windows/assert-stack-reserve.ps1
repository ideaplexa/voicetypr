# Fail unless a Windows PE executable reserves at least MinBytes of main-thread
# stack (MOI-1674). Reads SizeOfStackReserve from the PE32+ optional header.
param(
    [Parameter(Mandatory = $true)]
    [string]$ExePath,
    [long]$MinBytes = 8388608
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
    throw 'Executable not found'
}

$stream = [System.IO.File]::OpenRead((Resolve-Path -LiteralPath $ExePath).Path)
try {
    $reader = New-Object System.IO.BinaryReader($stream)
    $stream.Position = 0x3C
    $peOffset = $reader.ReadInt32()
    $stream.Position = $peOffset
    if ($reader.ReadUInt32() -ne 0x00004550) { throw 'Not a PE file' }
    $optionalHeader = $peOffset + 4 + 20
    $stream.Position = $optionalHeader
    if ($reader.ReadUInt16() -ne 0x20B) { throw 'Not a PE32+ executable' }
    $stream.Position = $optionalHeader + 72
    $reserve = $reader.ReadUInt64()
} finally {
    $stream.Dispose()
}

if ($reserve -lt $MinBytes) {
    throw "Main-thread stack reserve is $reserve bytes; expected at least $MinBytes"
}
Write-Host "OK: main-thread stack reserve is $reserve bytes (at least $MinBytes)."
