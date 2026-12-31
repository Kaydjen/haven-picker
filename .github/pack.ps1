# Checks that every file of a build is there and packs them into one archive: .zip for Windows,
# .tar.gz for Linux. build.txt inside says which build it is and has the SHA-256 of each program.
# HAVEN_VERSION or HAVEN_BUILD must be what the programs were built with.
param(
    [Parameter(Mandatory = $true)][string]$TargetDir,
    [Parameter(Mandatory = $true)][string]$Out,
    [Parameter(Mandatory = $true)][string]$Commit,
    [Parameter(Mandatory = $true)][string]$Branch,
    # The date of the commit.
    [Parameter(Mandatory = $true)][string]$Date,
    [string]$ExeSuffix
)
$ErrorActionPreference = 'Stop'
$windows = $env:OS -eq 'Windows_NT'
if (-not $PSBoundParameters.ContainsKey('ExeSuffix')) {
    $ExeSuffix = if ($windows) { '.exe' } else { '' }
}

$source = Split-Path -Parent $PSScriptRoot
$files = @()
foreach ($name in 'haven', 'launcher-plugin', 'calc-plugin', 'music-plugin') {
    $files += @{ From = Join-Path $TargetDir "$name$ExeSuffix"; To = "$name$ExeSuffix"; Program = $true }
}
foreach ($name in 'plugins/calc/plugin.toml', 'plugins/launcher/plugin.toml', 'plugins/music/plugin.toml', 'LICENSE') {
    $files += @{ From = Join-Path $source $name; To = $name; Program = $false }
}

$missing = @($files | Where-Object { -not (Test-Path -LiteralPath $_.From -PathType Leaf) })
if ($missing.Count -gt 0) {
    throw "missing: $(($missing | ForEach-Object { $_.From }) -join ', ')"
}

$Out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
$outDir = Split-Path -Parent $Out
$stage = Join-Path $outDir 'stage'
if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
$null = New-Item -ItemType Directory -Force -Path $stage

$culture = [Globalization.CultureInfo]::InvariantCulture
$utc = [DateTimeOffset]::Parse($Date, $culture).UtcDateTime.ToString('yyyy-MM-ddTHH:mm:ssZ', $culture)
$lines = @("commit $Commit")
# The same three names as haven gives itself (crates/haven-api/src/build.rs).
if ($env:HAVEN_VERSION) {
    $lines += 'kind release', "version $env:HAVEN_VERSION"
    $name = "haven $env:HAVEN_VERSION"
}
else {
    $lines += 'kind test'
    $name = if ($env:HAVEN_BUILD) { "Test build: $env:HAVEN_BUILD" } else { 'Own build' }
}
$lines += "branch $Branch", "date $utc", "name $name"

foreach ($file in $files) {
    $to = Join-Path $stage $file.To
    $null = New-Item -ItemType Directory -Force -Path (Split-Path -Parent $to)
    Copy-Item -LiteralPath $file.From -Destination $to
    if ($file.Program) {
        if (-not $windows) {
            & chmod +x $to
            if ($LASTEXITCODE -ne 0) { throw "chmod failed: $to" }
        }
        $hash = (Get-FileHash -LiteralPath $to -Algorithm SHA256).Hash.ToLowerInvariant()
        $lines += "sha256 $hash $($file.To)"
    }
}
# UTF-8 without a mark and with plain line ends: scripts on both systems read it.
[IO.File]::WriteAllText((Join-Path $stage 'build.txt'), (($lines -join "`n") + "`n"),
    (New-Object Text.UTF8Encoding $false))

if (Test-Path -LiteralPath $Out) { Remove-Item -LiteralPath $Out -Force }
if ($Out.EndsWith('.tar.gz')) {
    # The system's own tar: another one found on PATH may not take Windows paths.
    $tar = if ($windows) { Join-Path $env:SystemRoot 'System32\tar.exe' } else { 'tar' }
    $names = @(Get-ChildItem -LiteralPath $stage | ForEach-Object { $_.Name })
    & $tar -czf $Out -C $stage $names
    if ($LASTEXITCODE -ne 0) { throw 'tar failed' }
}
else {
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $Out
}
Remove-Item -LiteralPath $stage -Recurse -Force
$lines | Write-Host
