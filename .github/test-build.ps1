# Unpacks a build outside the source tree, starts it without windows and waits until the
# bundled plugins are ready. A missing plugin.toml or plugin program fails this.
param(
    [Parameter(Mandatory = $true)][string]$Zip,
    [Parameter(Mandatory = $true)][string]$WorkDir,
    [string]$Instance = 'ci',
    [int]$Seconds = 60
)
$ErrorActionPreference = 'Stop'
$suffix = if ($env:OS -eq 'Windows_NT') { '.exe' } else { '' }

$WorkDir = [IO.Path]::GetFullPath($WorkDir)
# haven also looks for plugins in a source tree above its folder, which would hide a gap.
for ($dir = $WorkDir; $dir; $dir = Split-Path -Parent $dir) {
    if (Test-Path -LiteralPath (Join-Path $dir 'plugins/launcher/plugin.toml')) {
        throw "the work folder must not be inside a source tree: $dir has plugins"
    }
}
if (Test-Path -LiteralPath $WorkDir) { Remove-Item -LiteralPath $WorkDir -Recurse -Force }
$app = Join-Path $WorkDir 'app'
$config = Join-Path $WorkDir 'config'
$null = New-Item -ItemType Directory -Force -Path $app, $config
Expand-Archive -LiteralPath $Zip -DestinationPath $app
# Unpacking a zip drops the execute bit, which only matters outside Windows.
if ($suffix -eq '') { Get-ChildItem -LiteralPath $app -File | ForEach-Object { & chmod +x $_.FullName } }
$haven = Join-Path $app "haven$suffix"

# A menu with the music player in the centre: only then its plugin starts.
Set-Content -LiteralPath (Join-Path $config 'config.toml') -Encoding ascii -Value @'
[menus.main]
hotkey = "Ctrl+Alt+Space"
centre = "music"

[[menus.main.slots]]
id = "reload1"
label = "Reload"
action = { type = "builtin", name = "reload" }

[[menus.main.slots]]
id = "reload2"
label = "Reload"
action = { type = "builtin", name = "reload" }

[[menus.main.slots]]
id = "reload3"
label = "Reload"
action = { type = "builtin", name = "reload" }

[[menus.main.slots]]
id = "reload4"
label = "Reload"
action = { type = "builtin", name = "reload" }
'@

# One command to the running haven, with a time limit. $null when it did not answer in time.
function Send-Haven([string]$Command) {
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = $haven
    $info.Arguments = "--instance $Instance $Command"
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $process = [System.Diagnostics.Process]::Start($info)
    $out = $process.StandardOutput.ReadToEndAsync()
    $err = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit(15000)) {
        $process.Kill()
        return $null
    }
    return @{ Code = $process.ExitCode; Out = $out.Result; Err = $err.Result }
}

$running = Start-Process -FilePath $haven -PassThru `
    -ArgumentList "--headless --instance $Instance --config-dir `"$config`"" `
    -RedirectStandardOutput (Join-Path $WorkDir 'out.txt') `
    -RedirectStandardError (Join-Path $WorkDir 'err.txt')
# Without this, Windows PowerShell and pwsh may lose the exit code.
$null = $running.Handle
$state = $null
$ok = $false
try {
    $until = (Get-Date).AddSeconds($Seconds)
    while (-not $ok -and (Get-Date) -lt $until -and -not $running.HasExited) {
        Start-Sleep -Seconds 1
        $answer = Send-Haven 'state'
        if (-not $answer -or $answer.Code -ne 0) { continue }
        $state = $answer.Out | ConvertFrom-Json
        $ready = @($state.plugins | Where-Object { $_.state -eq 'Ready' } | ForEach-Object { $_.id })
        $ok = @('calc', 'launcher', 'music' | Where-Object { $ready -notcontains $_ }).Count -eq 0
    }
    if (-not $ok) {
        throw 'the plugins calc, launcher and music did not all become ready'
    }
    $answer = Send-Haven 'quit'
    if (-not $answer -or $answer.Code -ne 0) { throw 'haven quit failed' }
    if (-not $running.WaitForExit(20000)) { throw 'haven did not end after quit' }
    Write-Host 'The build works: calc, launcher and music are ready.'
}
catch {
    Write-Host '--- last state'
    if ($state) { $state | ConvertTo-Json -Depth 6 | Write-Host }
    $logs = @(Join-Path $WorkDir 'out.txt') + (Join-Path $WorkDir 'err.txt')
    $logs += @(Get-ChildItem -Path (Join-Path $config 'state') -Filter '*.log' -Recurse -ErrorAction SilentlyContinue |
            ForEach-Object { $_.FullName })
    foreach ($log in $logs) {
        if (Test-Path -LiteralPath $log) {
            Write-Host "--- $log"
            Get-Content -LiteralPath $log | Write-Host
        }
    }
    throw
}
finally {
    if (-not $running.HasExited) { $running.Kill() }
}
