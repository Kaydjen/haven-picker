# Checks that every file of a build is there and packs them into one zip.
# build.txt (commit, date, SHA-256 of each program) goes into the zip and beside it.
param(
    [Parameter(Mandatory = $true)][string]$TargetDir,
    [Parameter(Mandatory = $true)][string]$Out,
    [Parameter(Mandatory = $true)][string]$Commit,
    [string]$ExeSuffix
)
$ErrorActionPreference = 'Stop'
if (-not $PSBoundParameters.ContainsKey('ExeSuffix')) {
    $ExeSuffix = if ($env:OS -eq 'Windows_NT') { '.exe' } else { '' }
}

$source = Split-Path -Parent $PSScriptRoot
$files = @()
foreach ($name in 'haven', 'launcher-plugin', 'calc-plugin', 'music-plugin') {
    $files += @{ From = Join-Path $TargetDir "$name$ExeSuffix"; To = "$name$ExeSuffix"; Program = $true }
}
foreach ($name in 'calc', 'launcher', 'music') {
    $to = "plugins/$name/plugin.toml"
    $files += @{ From = Join-Path $source $to; To = $to; Program = $false }
}

$missing = @($files | Where-Object { -not (Test-Path -LiteralPath $_.From -PathType Leaf) })
if ($missing.Count -gt 0) {
    throw "missing: $(($missing | ForEach-Object { $_.From }) -join ', ')"
}

$outDir = Split-Path -Parent ([IO.Path]::GetFullPath($Out))
$stage = Join-Path $outDir 'stage'
if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
$null = New-Item -ItemType Directory -Force -Path $stage

$lines = @("commit $Commit", "date $((Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ'))")
foreach ($file in $files) {
    $to = Join-Path $stage $file.To
    $null = New-Item -ItemType Directory -Force -Path (Split-Path -Parent $to)
    Copy-Item -LiteralPath $file.From -Destination $to
    if ($file.Program) {
        $hash = (Get-FileHash -LiteralPath $to -Algorithm SHA256).Hash.ToLowerInvariant()
        $lines += "sha256 $hash $($file.To)"
    }
}
Set-Content -LiteralPath (Join-Path $stage 'build.txt') -Value $lines -Encoding ascii
Copy-Item -LiteralPath (Join-Path $stage 'build.txt') -Destination (Join-Path $outDir 'build.txt')

if (Test-Path -LiteralPath $Out) { Remove-Item -LiteralPath $Out -Force }
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $Out
Remove-Item -LiteralPath $stage -Recurse -Force
$lines | Write-Host
